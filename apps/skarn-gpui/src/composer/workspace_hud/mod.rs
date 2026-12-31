use super::*;

mod isolation_section;
mod pills_and_tasks;
mod plane_popover;

struct HudPills<'a> {
    todo_summary: &'a ActiveTodoSummary,
    animate_task_peak: bool,
    ws_open: bool,
    is_worktree: bool,
    active_plane: &'a PlaneDescriptor,
    is_dark: bool,
    is_scratch: bool,
    ws_pill_label: String,
    low_quota_token: Option<(String, bool)>,
    plane_update_token: Option<String>,
    show_diff_pill: bool,
    diff_stats: crate::runtime_bridge::WorkingTreeDiffStats,
    show_task_peak: bool,
    tasks_inspector_open: bool,
    has_todos: bool,
    is_streaming: bool,
    tasks_open: bool,
}

struct TasksPopover {
    tasks_open: bool,
    show_task_peak: bool,
    has_todos: bool,
    todo_summary: ActiveTodoSummary,
    anim_opacity: f32,
    is_streaming: bool,
    todos: Vec<TodoDto>,
    anim_offset_y: f32,
}

struct PlaneSection<'a> {
    available_planes: Vec<PlaneDescriptor>,
    active_plane: &'a PlaneDescriptor,
    plane_updates: std::collections::BTreeMap<skarn_protocol::PlaneId, PlaneUpdateInfoDto>,
    plane_installs:
        std::collections::BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneInstallState>,
    streaming_planes: std::collections::BTreeSet<skarn_protocol::PlaneId>,
    auth_required_planes: std::collections::BTreeSet<skarn_protocol::PlaneId>,
    ws_local_only: bool,
    is_streaming: bool,
    plane_updates_checking: bool,
    is_dark: bool,
    plane_err: Option<String>,
}

struct IsolationSection {
    effective_basename: Option<String>,
    isolation_mode_label: String,
    is_worktree: bool,
    is_git_repo: bool,
    confirm_dirty_for_active: bool,
    active_sid_for_cleanup: Option<SessionId>,
    active_sid_for_force: Option<SessionId>,
    cleanup_err: Option<String>,
    is_scratch: bool,
    diff_stats: crate::runtime_bridge::WorkingTreeDiffStats,
}

pub(super) fn plane_capability_pills(caps: PlaneCapabilities) -> Vec<&'static str> {
    let mut pills = Vec::with_capacity(3);
    if caps.checkpoints {
        pills.push("Checkpoints");
    }
    if caps.approvals {
        pills.push("Approvals");
    }
    if caps.worktrees {
        pills.push("Worktrees");
    }
    pills
}

pub(super) fn plane_switch_block_reason(
    desc: &PlaneDescriptor,
    is_active: bool,
    is_streaming: bool,
) -> Option<&'static str> {
    if is_active {
        return None;
    }
    if !desc.available {
        return Some(plane_cli_hint(desc.kind));
    }
    if desc.auth_state == skarn_protocol::PlaneAuthState::AuthRequired {
        return Some("Sign-in required");
    }
    if is_streaming {
        return Some("Wait for turn to finish");
    }
    None
}

pub(super) fn format_workspace_hud_pill_label(
    plane_label: &str,
    is_worktree: bool,
    worktree_branch: Option<&str>,
    project_branch: Option<&str>,
) -> String {
    let branch = if is_worktree {
        worktree_branch
    } else {
        project_branch
    }
    .map(str::trim)
    .filter(|b| !b.is_empty());
    match branch {
        Some(b) => format!("{plane_label} · {b}"),
        None => plane_label.to_string(),
    }
}

/// Progressive disclosure low-quota token for the Composer Workspace HUD pill.
/// Returns `None` when remaining quota is > 20% or when no structured windows exist.
/// Returns `Some((token, is_limit_reached))` when lowest window is <= 20%.
pub(super) fn usage_pill_low_quota_token(
    snapshot: &PlaneUsageSnapshotDto,
) -> Option<(String, bool)> {
    if snapshot.status != PlaneUsageStatus::Available {
        return None;
    }
    let lowest = snapshot.lowest_window()?;
    let pct = lowest.remaining_percent.clamp(0.0, 100.0);
    if pct > 20.0 {
        return None;
    }
    let rounded = pct.round() as i32;
    if rounded <= 0 {
        return Some(("Limit reached".to_owned(), true));
    }
    Some((format!("{} {}%", lowest.label, rounded), false))
}

/// Quiet muted Pyrite update indicator for the Composer Workspace HUD pill.
/// Returns `None` when zero installed external planes report `UpdateAvailable`.
pub(super) fn plane_update_pill_token(count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some("1 update".to_owned()),
        n => Some(format!("{n} updates")),
    }
}

/// Compact `CommitMono` version delta string for a plane row inside the HUD popover.
pub(super) fn format_plane_version_delta(info: &PlaneUpdateInfoDto) -> Option<String> {
    match (
        info.installed_version.as_deref(),
        info.latest_version.as_deref(),
    ) {
        (Some(cur), Some(lat)) if cur != lat => Some(format!("{cur} → {lat}")),
        (None, Some(lat))
            if matches!(
                info.state,
                PlaneUpdateState::UpdateAvailable | PlaneUpdateState::ManualRequired
            ) =>
        {
            Some(format!("→ {lat}"))
        }
        (Some(cur), _) => Some(format!("v{cur}")),
        _ => None,
    }
}

/// Convert Unix epoch seconds to `(year, month, day, weekday_0_sun, hour, minute)` in UTC.
fn civil_from_epoch_secs(epoch_secs: i64) -> (i64, u32, u32, usize, i64, i64) {
    let days = epoch_secs.div_euclid(86_400);
    let secs_of_day = epoch_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let weekday = (days + 4).rem_euclid(7) as usize; // 1970-01-01 was Thursday (4)

    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    (y, m as u32, d as u32, weekday, hour, minute)
}

/// Format a reset timestamp compactly in UTC (`18:40 UTC` for 5h, `Thu 09:00 UTC` for weekly).
fn format_usage_reset_time(kind: UsageWindowKind, epoch_secs: i64) -> String {
    const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let (_, _, _, weekday, hour, minute) = civil_from_epoch_secs(epoch_secs);
    match kind {
        UsageWindowKind::FiveHour => format!("{hour:02}:{minute:02} UTC"),
        UsageWindowKind::Weekly => format!("{} {hour:02}:{minute:02} UTC", WEEKDAYS[weekday]),
        UsageWindowKind::Other { duration_mins } if duration_mins > 1_440 => {
            format!("{} {hour:02}:{minute:02} UTC", WEEKDAYS[weekday])
        }
        UsageWindowKind::Other { .. } => format!("{hour:02}:{minute:02} UTC"),
    }
}

/// Return the brand icon for the composer's execution-plane pill so it matches
/// the exact brand mark rendered inside the `EXECUTION PLANE` popover.
pub(super) fn workspace_pill_brand(plane: &PlaneDescriptor) -> BrandId {
    brand_for_plane(plane.kind)
}

/// Format a relative quota reset countdown (`resets in 2d 5h`, `resets in 4h`,
/// `resets in 12m`, or `resets soon` when `< 1m` or already elapsed).
pub(super) fn format_reset_in(reset_at_epoch_secs: i64, now_epoch_secs: i64) -> String {
    let remaining = reset_at_epoch_secs.saturating_sub(now_epoch_secs);
    if remaining < 60 {
        return "resets soon".to_owned();
    }
    let total_mins = remaining / 60;
    if total_mins >= 24 * 60 {
        let days = total_mins / (24 * 60);
        let hours = (total_mins % (24 * 60)) / 60;
        if hours == 0 {
            format!("resets in {days}d")
        } else {
            format!("resets in {days}d {hours}h")
        }
    } else if total_mins >= 60 {
        let hours = total_mins / 60;
        let mins = total_mins % 60;
        if mins == 0 {
            format!("resets in {hours}h")
        } else {
            format!("resets in {hours}h {mins}m")
        }
    } else {
        format!("resets in {total_mins}m")
    }
}

/// Format one `UsageWindowDto` row label (e.g. `5h · 82% left · resets in 4h 12m`).
pub(super) fn format_usage_window_row(window: &UsageWindowDto, now_epoch_secs: i64) -> String {
    let pct = window.remaining_percent.clamp(0.0, 100.0).round() as i32;
    let status_part = if pct <= 0 {
        "Limit reached".to_owned()
    } else {
        format!("{pct}% left")
    };
    match window.resets_at_epoch_secs {
        Some(ts) => {
            let when = format_reset_in(ts, now_epoch_secs);
            format!("{} · {status_part} · {when}", window.label)
        }
        None => format!("{} · {status_part}", window.label),
    }
}

fn is_login_prompt_usage_note(note: &str) -> bool {
    let lower = note.to_ascii_lowercase();
    lower.contains("agy acp --login")
        || lower.contains("agy.exe login")
        || lower.contains("agy login")
        || lower.contains("please sign in")
        || lower.contains("sign in natively to view quota")
        || lower.contains("run 'agy")
}

/// Honest single-line fallback text when a plane does not have structured usage windows.
#[cfg(test)]
pub(super) fn usage_fallback_message(snapshot: &PlaneUsageSnapshotDto) -> String {
    usage_fallback_message_for_plane(snapshot, false)
}

/// Plane-auth-aware usage fallback text. When the canonical merged plane view is
/// already authenticated, never emit stale login prompts like
/// `"Run 'agy acp --login' to view quota"`.
pub(super) fn usage_fallback_message_for_plane(
    snapshot: &PlaneUsageSnapshotDto,
    plane_is_authenticated: bool,
) -> String {
    if snapshot.status == PlaneUsageStatus::Unsupported {
        if let Some(note) = snapshot
            .note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "API key / external quota")
        {
            return note.to_owned();
        }
        return "Managed by provider API key".to_owned();
    }
    let is_antigravity =
        snapshot.plane_id.as_str() == skarn_protocol::PlaneId::antigravity_acp().as_str();
    let raw_note = snapshot
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if plane_is_authenticated {
        if let Some(note) = raw_note.filter(|n| !is_login_prompt_usage_note(n)) {
            return note.to_owned();
        }
        if snapshot.status == PlaneUsageStatus::AuthRequired
            || raw_note.is_some_and(is_login_prompt_usage_note)
        {
            return if is_antigravity {
                "Quota meter unavailable in isolated ACP mode".to_owned()
            } else {
                "Quota meter unavailable".to_owned()
            };
        }
        if snapshot.status == PlaneUsageStatus::Error {
            return "Unable to load usage".to_owned();
        }
        return if is_antigravity {
            "Quota meter unavailable in isolated ACP mode".to_owned()
        } else {
            "No usage data yet".to_owned()
        };
    }
    if let Some(note) = raw_note {
        return note.to_owned();
    }
    match snapshot.status {
        PlaneUsageStatus::Unsupported => "Managed by provider API key".to_owned(),
        PlaneUsageStatus::AuthRequired => "Sign in natively to view quota".to_owned(),
        PlaneUsageStatus::Error => "Unable to load usage".to_owned(),
        PlaneUsageStatus::Unavailable | PlaneUsageStatus::Available => {
            "No usage data yet".to_owned()
        }
    }
}

fn workspace_root_basename(root: &str) -> String {
    let clean = skarn_fs::strip_verbatim_prefix(root);
    let trimmed = clean.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return clean.into_owned();
    }
    Path::new(trimmed)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| trimmed.to_string())
}

pub(super) fn should_show_task_peak_pill(has_todos: bool, is_streaming: bool) -> bool {
    has_todos || is_streaming
}

/// Suppress the top-right streaming pill & pulse while the inline cold-start
/// launch row above the composer is already showing startup status.
pub(super) fn task_peak_effective_streaming(is_streaming: bool, is_launching: bool) -> bool {
    is_streaming && !is_launching
}

pub(super) fn should_animate_task_peak(
    has_todos: bool,
    has_in_progress: bool,
    is_streaming: bool,
    reduce_motion: bool,
) -> bool {
    is_streaming && !reduce_motion && (has_in_progress || !has_todos)
}

pub(super) fn next_worktree_cleanup_state_after_result(
    session_id: &SessionId,
    result: &Result<(), skarn_protocol::ProtocolErrorDto>,
) -> WorktreeCleanupState {
    match result {
        Err(err) if err.code == "dirty_worktree" => WorktreeCleanupState::ConfirmDirty {
            session_id: session_id.clone(),
        },
        _ => WorktreeCleanupState::Idle,
    }
}

pub(super) fn format_task_peak_count_label(
    summary: &ActiveTodoSummary,
    is_streaming: bool,
) -> String {
    if summary.total == 0 {
        return if is_streaming {
            "Running turn…".to_string()
        } else {
            String::new()
        };
    }
    if summary.all_completed {
        format!("Completed · {}/{}", summary.completed, summary.total)
    } else {
        format!("{}/{}", summary.completed, summary.total)
    }
}

pub(super) struct ActiveTodoSummary {
    completed: usize,
    total: usize,
    has_in_progress: bool,
    all_completed: bool,
    active_title: Option<String>,
}

pub(super) fn summarize_todos(todos: &[TodoDto]) -> ActiveTodoSummary {
    let total = todos.len();
    let completed = todos
        .iter()
        .filter(|td| td.status == TodoStatusDto::Completed)
        .count();
    let in_progress = todos
        .iter()
        .find(|td| td.status == TodoStatusDto::InProgress);
    let has_in_progress = in_progress.is_some();
    let all_completed = total > 0 && completed == total;
    let active_title = in_progress
        .map(|td| td.title.clone())
        .or_else(|| {
            todos
                .iter()
                .find(|td| {
                    td.status == TodoStatusDto::Pending || td.status == TodoStatusDto::Blocked
                })
                .map(|td| td.title.clone())
        })
        .or_else(|| {
            if all_completed {
                Some("All tasks completed".to_string())
            } else {
                None
            }
        });
    ActiveTodoSummary {
        completed,
        total,
        has_in_progress,
        all_completed,
        active_title,
    }
}

impl ComposerView {
    pub(super) fn render_workspace_grounding_strip(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let reduce_motion = cx.reduce_motion();
        let ws_open = self.active_popover == Some(ActivePopover::Workspace);
        let tasks_open = self.active_popover == Some(ActivePopover::Tasks);
        let (
            active_session_id,
            active_project,
            diff_stats,
            todos,
            has_todos,
            todo_summary,
            is_streaming,
            is_launching,
            inspector_open,
            inspector_tab,
            available_planes,
            active_plane,
            active_plane_usage,
            active_usage_refreshing,
            plane_updates,
            plane_installs,
            plane_updates_checking,
            plane_updates_available,
            streaming_planes,
            auth_required_planes,
            ws_local_only,
            is_worktree,
            worktree_branch,
            effective_root,
        ) = self.bridge.read_with(cx, |b, _| {
            let session_todos = b
                .active_session()
                .map(|s| s.todos.as_slice())
                .unwrap_or(&[]);
            let has_todos = !session_todos.is_empty();
            let todo_summary = summarize_todos(session_todos);
            let todos = if tasks_open {
                session_todos.to_vec()
            } else {
                Vec::new()
            };
            let active_plane = b.active_session_plane();
            let active_plane_usage = b.plane_usage(&active_plane.id);
            let active_usage_refreshing = b.is_plane_usage_refreshing(&active_plane.id);
            let (
                available_planes,
                plane_updates,
                plane_installs,
                streaming_planes,
                auth_required_planes,
                effective_root,
            ) = if ws_open {
                let merged = b.merged_planes();
                let planes: Vec<PlaneDescriptor> =
                    merged.iter().map(|m| m.descriptor.clone()).collect();
                let streaming: std::collections::BTreeSet<skarn_protocol::PlaneId> = merged
                    .iter()
                    .filter(|m| b.is_plane_streaming(&m.descriptor.id))
                    .map(|m| m.descriptor.id.clone())
                    .collect();
                let auth_req: std::collections::BTreeSet<skarn_protocol::PlaneId> = merged
                    .iter()
                    .filter(|m| m.is_auth_required())
                    .map(|m| m.descriptor.id.clone())
                    .collect();
                let updates = merged
                    .iter()
                    .filter_map(|m| m.update_info.clone().map(|u| (m.descriptor.id.clone(), u)))
                    .collect();
                let installs = merged
                    .iter()
                    .filter_map(|m| {
                        m.install_state
                            .clone()
                            .map(|s| (m.descriptor.id.clone(), s))
                    })
                    .collect();
                (
                    planes,
                    updates,
                    installs,
                    streaming,
                    auth_req,
                    b.active_effective_workspace_root().map(str::to_owned),
                )
            } else {
                (
                    Vec::new(),
                    std::collections::BTreeMap::new(),
                    std::collections::BTreeMap::new(),
                    std::collections::BTreeSet::new(),
                    std::collections::BTreeSet::new(),
                    None,
                )
            };
            (
                b.active_session_id.clone(),
                b.active_project(),
                b.git_diff_stats,
                todos,
                has_todos,
                todo_summary,
                b.is_active_turn_running(),
                b.active_session_launch_state().is_some(),
                b.inspector_open,
                b.inspector_tab,
                available_planes,
                active_plane,
                active_plane_usage,
                active_usage_refreshing,
                plane_updates,
                plane_installs,
                b.is_plane_updates_checking(),
                b.plane_updates_available_count(),
                streaming_planes,
                auth_required_planes,
                b.local_only,
                b.active_session_is_worktree(),
                b.active_session_worktree_branch().map(str::to_owned),
                effective_root,
            )
        });
        let is_dark = !t.variant.is_light();

        let is_scratch = active_project.is_none();
        let is_git_repo = active_project.as_ref().is_some_and(|p| p.is_git_repo);
        let tasks_inspector_open = inspector_open && inspector_tab == InspectorTab::Tasks;
        let effective_streaming_for_peak =
            task_peak_effective_streaming(is_streaming, is_launching);
        let show_task_peak = should_show_task_peak_pill(has_todos, effective_streaming_for_peak);
        let animate_task_peak = should_animate_task_peak(
            has_todos,
            todo_summary.has_in_progress,
            effective_streaming_for_peak,
            reduce_motion,
        );
        let anim_progress = self.popover_spring.value.clamp(0.0, 1.0);
        let anim_offset_y = (1.0 - anim_progress) * 6.0;
        let anim_opacity = 0.25 + 0.75 * anim_progress;

        let active_plane_label = plane_display_label(&active_plane);
        let ws_pill_label = format_workspace_hud_pill_label(
            active_plane_label,
            is_worktree,
            worktree_branch.as_deref(),
            active_project.as_ref().and_then(|p| p.branch.as_deref()),
        );
        let low_quota_token = usage_pill_low_quota_token(&active_plane_usage);
        let plane_update_token = plane_update_pill_token(plane_updates_available);

        let ws_pill_out_check = self.ws_pill_bounds.clone();

        #[cfg(test)]
        {
            let mut hb = self.last_hud_bounds.borrow_mut();
            hb.workspace_popover = None;
            hb.skarn_native_row = None;
            hb.skarn_native_label = None;
            hb.tasks_popover = None;
            hb.tasks_popover_header = None;
            hb.tasks_popover_first_row = None;
            hb.diff_pill = None;
            hb.tasks_pill = None;
        }
        #[cfg(test)]
        let hud_ws_pop_sink = self.last_hud_bounds.clone();

        let show_diff_pill = !is_scratch && diff_stats.is_dirty();

        let strip = self.render_hud_pills(
            t,
            HudPills {
                todo_summary: &todo_summary,
                animate_task_peak,
                ws_open,
                is_worktree,
                active_plane: &active_plane,
                is_dark,
                is_scratch,
                ws_pill_label,
                low_quota_token,
                plane_update_token,
                show_diff_pill,
                diff_stats,
                show_task_peak,
                tasks_inspector_open,
                has_todos,
                is_streaming,
                tasks_open,
            },
            cx,
        );
        let strip = strip
            // Workspace HUD Popover (Execution Plane + Workspace Isolation, 320px, viewport-clamped)
            .when(ws_open, |strip| {
                let effective_basename = effective_root
                    .as_deref()
                    .map(workspace_root_basename)
                    .filter(|s| !s.is_empty());
                let isolation_mode_label = if is_worktree {
                    let br = worktree_branch.as_deref().unwrap_or("isolated");
                    format!("Worktree: {br}")
                } else {
                    "Direct".to_string()
                };
                let confirm_dirty_for_active = matches!(
                    (&self.worktree_cleanup_state, &active_session_id),
                    (WorktreeCleanupState::ConfirmDirty { session_id }, Some(active_sid))
                        if session_id == active_sid
                );
                let plane_err = self.plane_switch_error.clone();
                let cleanup_err = self.worktree_cleanup_error.clone();
                let active_sid_for_cleanup = active_session_id.clone();
                let active_sid_for_force = active_session_id.clone();

                let body = div()
                    .id("composer-workspace-popover")
                    .relative()
                    .w(px(336.0))
                    .max_w_full()
                    .min_w_0()
                    .p(px(SPACE_1))
                    .rounded(px(RADIUS_MD))
                    .bg(t.surface_floating)
                    .border_1()
                    .border_color(t.grid_major)
                    .opacity(anim_opacity)
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_HALF))
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_mouse_down_out(cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        if let Some(b) = ws_pill_out_check.get() {
                            if b.contains(&ev.position) {
                                return;
                            }
                        }
                        if this.active_popover == Some(ActivePopover::Workspace) {
                            this.set_active_popover(None, cx.reduce_motion());
                            cx.notify();
                        }
                    }))
                    .when(cfg!(test), |el| {
                        #[cfg(test)]
                        {
                            let pop_sink = hud_ws_pop_sink.clone();
                            el.child(
                                gpui::canvas(
                                    move |b, _, _| {
                                        pop_sink.borrow_mut().workspace_popover = Some(b);
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .inset_0()
                                .size_full(),
                            )
                        }
                        #[cfg(not(test))]
                        {
                            el
                        }
                    });

                let body = self.append_plane_section(
                    body,
                    t,
                    PlaneSection {
                        available_planes,
                        active_plane: &active_plane,
                        plane_updates,
                        plane_installs,
                        streaming_planes,
                        auth_required_planes,
                        ws_local_only,
                        is_streaming,
                        plane_updates_checking,
                        is_dark,
                        plane_err,
                    },
                    cx,
                );
                let body = self.append_usage_section(
                    body,
                    t,
                    active_plane,
                    active_plane_usage,
                    active_usage_refreshing,
                    cx,
                );
                let body = self.append_isolation_section(
                    body,
                    t,
                    IsolationSection {
                        effective_basename,
                        isolation_mode_label,
                        is_worktree,
                        is_git_repo,
                        confirm_dirty_for_active,
                        active_sid_for_cleanup,
                        active_sid_for_force,
                        cleanup_err,
                        is_scratch,
                        diff_stats,
                    },
                    cx,
                );

                strip.child(
                    div()
                        .absolute()
                        .bottom(px(28.0 - anim_offset_y))
                        .left_0()
                        .child(
                            deferred(
                                anchored()
                                    .anchor(Anchor::BottomLeft)
                                    .snap_to_window_with_margin(px(8.0))
                                    .child(body),
                            )
                            .priority(30),
                        ),
                )
            });

        self.append_tasks_popover(
            strip,
            t,
            TasksPopover {
                tasks_open,
                show_task_peak,
                has_todos,
                todo_summary,
                anim_opacity,
                is_streaming,
                todos,
                anim_offset_y,
            },
            cx,
        )
    }
}
