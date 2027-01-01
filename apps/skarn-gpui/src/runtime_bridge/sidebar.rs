use super::*;

/// Strictly mutually exclusive single-state indicator for sidebar session rows.
/// Priority order: `NeedsApproval` > `Working` > `Error` > `Unread` > `Idle`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SidebarStatus {
    NeedsApproval,
    Working,
    Error,
    Unread,
    Idle,
}

impl SidebarStatus {
    pub const fn tooltip(self) -> &'static str {
        match self {
            Self::NeedsApproval => "Action required",
            Self::Working => "Running",
            Self::Error => "Last turn failed",
            Self::Unread => "Unread",
            Self::Idle => "Idle",
        }
    }
}

/// Derive ONE mutually exclusive session status in strict priority order:
/// `NeedsApproval > Working > Error > Unread > Idle`.
pub fn derive_sidebar_status(
    has_pending_approval: bool,
    is_running: bool,
    has_error: bool,
    has_unread: bool,
) -> SidebarStatus {
    if has_pending_approval {
        SidebarStatus::NeedsApproval
    } else if is_running {
        SidebarStatus::Working
    } else if has_error {
        SidebarStatus::Error
    } else if has_unread {
        SidebarStatus::Unread
    } else {
        SidebarStatus::Idle
    }
}

/// Quiet bottom-left sidebar radar summary for background sessions needing attention or running.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SidebarRadarSummary {
    pub needs_approval_count: usize,
    pub working_count: usize,
    pub target_session_id: SessionId,
}

impl SidebarRadarSummary {
    pub fn label(&self) -> String {
        match (self.needs_approval_count, self.working_count) {
            (a, w) if a > 0 && w > 0 => format!(
                "{a} {} · {w} running",
                if a == 1 {
                    "needs approval"
                } else {
                    "need approval"
                }
            ),
            (a, 0) => format!(
                "{a} {}",
                if a == 1 {
                    "needs approval"
                } else {
                    "need approval"
                }
            ),
            (0, w) => format!("{w} running"),
            _ => String::new(),
        }
    }
}

/// Compute the active-runs radar summary from **background** sessions only
/// (excluding `active_session_id`). Priority target: `NeedsApproval` > `Working`.
pub fn compute_sidebar_radar(
    groups: &[ProjectGroupView],
    active_session_id: Option<&SessionId>,
) -> Option<SidebarRadarSummary> {
    let mut needs_approval_count = 0usize;
    let mut working_count = 0usize;
    let mut first_approval: Option<SessionId> = None;
    let mut first_working: Option<SessionId> = None;

    for group in groups {
        for row in &group.sessions {
            if active_session_id == Some(&row.session_id) {
                continue;
            }
            match row.status {
                SidebarStatus::NeedsApproval => {
                    needs_approval_count += 1;
                    if first_approval.is_none() {
                        first_approval = Some(row.session_id.clone());
                    }
                }
                SidebarStatus::Working => {
                    working_count += 1;
                    if first_working.is_none() {
                        first_working = Some(row.session_id.clone());
                    }
                }
                SidebarStatus::Error | SidebarStatus::Unread | SidebarStatus::Idle => {}
            }
        }
    }

    let target_session_id = first_approval.or(first_working)?;
    Some(SidebarRadarSummary {
        needs_approval_count,
        working_count,
        target_session_id,
    })
}

/// Format compact relative timestamps (`now`, `5m`, `2h`, `3d`, `2mo`, `1y`).
pub fn format_compact_relative_time(timestamp_ms: u64, now_ms: u64) -> String {
    let diff_ms = now_ms.saturating_sub(timestamp_ms);
    let seconds = diff_ms / 1000;
    if seconds < 60 {
        return "now".to_string();
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes}m");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours}h");
    }
    let days = hours / 24;
    if days < 30 {
        return format!("{days}d");
    }
    let months = days / 30;
    if months < 12 {
        return format!("{months}mo");
    }
    format!("{}y", days / 365)
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// One session row in the sidebar navigation rail.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionRowView {
    pub session_id: SessionId,
    pub title: String,
    pub status: SidebarStatus,
    pub updated_at: Option<u64>,
    pub relative_time: Option<String>,
    pub pinned: bool,
    pub is_running: bool,
    pub model_id: Option<String>,
    pub project_path: Option<String>,
    pub project_name: Option<String>,
}

/// Sessions grouped by project workspace (active project first, scratch last).
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectGroupView {
    pub key: String,
    pub label: String,
    pub project_path: Option<String>,
    pub is_active_project: bool,
    pub is_scratch: bool,
    pub sessions: Vec<SessionRowView>,
    pub latest_updated_at: u64,
}

fn collapse_redundant_slashes(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut prev_slash = false;
    for ch in path.chars() {
        if ch == '/' {
            if !prev_slash {
                out.push('/');
                prev_slash = true;
            }
        } else {
            out.push(ch);
            prev_slash = false;
        }
    }
    out
}

fn normalize_project_path(path: Option<&str>) -> Option<String> {
    let trimmed = path?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let clean = skarn_fs::strip_verbatim_prefix(trimmed);
    let normalized = clean.replace('\\', "/");
    #[cfg(windows)]
    let normalized = {
        if let Some(rest) = normalized.strip_prefix("//") {
            format!("//{}", collapse_redundant_slashes(rest))
        } else {
            collapse_redundant_slashes(&normalized)
        }
    };
    #[cfg(not(windows))]
    let normalized = collapse_redundant_slashes(&normalized);
    let stripped = normalized.trim_end_matches('/');
    if stripped.is_empty() {
        Some(normalized)
    } else {
        Some(stripped.to_string())
    }
}

pub(super) fn project_key(path: Option<&str>) -> String {
    let Some(normalized) = normalize_project_path(path) else {
        return "__no_project__".to_string();
    };
    #[cfg(windows)]
    {
        normalized.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        normalized
    }
}

fn project_label(path: Option<&str>, explicit_name: Option<&str>) -> String {
    if let Some(name) = explicit_name
        .map(str::trim)
        .filter(|n| !n.is_empty() && *n != "No workspace open")
    {
        return name.to_string();
    }
    let Some(norm) = normalize_project_path(path) else {
        return "No Project".to_string();
    };
    norm.split('/')
        .rfind(|part| !part.is_empty())
        .unwrap_or(norm.as_str())
        .to_string()
}

pub fn build_project_groups(
    live: &[AgentSessionLiveDto],
    durable: &[AgentSessionSummaryDto],
    active_project_path: Option<&str>,
    active_project_name: Option<&str>,
    unread_sessions: &HashSet<SessionId>,
    now_ms: u64,
) -> Vec<ProjectGroupView> {
    let mut rows: HashMap<String, SessionRowView> = HashMap::new();

    for summary in durable {
        let sid = summary.session_id.clone();
        let has_pending = summary.pending.is_some();
        let has_unread = unread_sessions.contains(&sid);
        let status = derive_sidebar_status(has_pending, false, false, has_unread);
        let updated = (summary.updated_at > 0).then_some(summary.updated_at);
        let relative_time = updated.map(|ts| format_compact_relative_time(ts, now_ms));
        let title = if summary.title.trim().is_empty() {
            "Untitled session".to_string()
        } else if !summary.title_is_custom
            && !is_placeholder_session_title(&summary.title)
            && should_auto_retitle(&summary.title, false)
        {
            derive_session_title(&summary.title)
        } else {
            summary.title.clone()
        };
        rows.insert(
            sid.as_str().to_string(),
            SessionRowView {
                session_id: sid,
                title,
                status,
                updated_at: updated,
                relative_time,
                pinned: summary.pinned,
                is_running: false,
                model_id: summary.model.clone(),
                project_path: summary.project_path.clone(),
                project_name: summary.project_name.clone(),
            },
        );
    }

    for session in live {
        let sid = session.session_id.clone();
        let key = sid.as_str().to_string();
        let prev = rows.get(&key);
        let is_running = session.active_request_id.is_some()
            || matches!(
                session.state.as_ref().map(|s| s.state),
                Some(AgentPhase::Thinking | AgentPhase::RunningTool | AgentPhase::AwaitingApproval)
            );
        let has_pending = !session.approvals.is_empty()
            || matches!(
                session.state.as_ref().map(|s| s.state),
                Some(AgentPhase::AwaitingApproval)
            );
        let has_error = session.last_error.is_some();
        let has_unread = unread_sessions.contains(&sid);
        let status = derive_sidebar_status(has_pending, is_running, has_error, has_unread);
        let updated = session
            .updated_at
            .or(session.created_at)
            .or(prev.and_then(|p| p.updated_at));
        let relative_time = updated.map(|ts| format_compact_relative_time(ts, now_ms));
        let title = if session.title.trim().is_empty() {
            prev.map(|p| p.title.clone())
                .unwrap_or_else(|| "New Session".to_string())
        } else if !session.title_is_custom && should_auto_retitle(&session.title, false) {
            session
                .messages
                .iter()
                .find(|m| m.role == skarn_protocol::MessageRole::User && !m.text.trim().is_empty())
                .map(|m| derive_session_title(&m.text))
                .or_else(|| {
                    (!is_placeholder_session_title(&session.title))
                        .then(|| derive_session_title(&session.title))
                })
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| session.title.clone())
        } else {
            session.title.clone()
        };
        let project_path = session
            .project_path
            .clone()
            .or_else(|| prev.and_then(|p| p.project_path.clone()));
        let project_name = session
            .project_name
            .clone()
            .or_else(|| prev.and_then(|p| p.project_name.clone()));

        rows.insert(
            key,
            SessionRowView {
                session_id: sid,
                title,
                status,
                updated_at: updated,
                relative_time,
                pinned: session.pinned || prev.is_some_and(|p| p.pinned),
                is_running,
                model_id: session
                    .model_id
                    .clone()
                    .or_else(|| prev.and_then(|p| p.model_id.clone())),
                project_path,
                project_name,
            },
        );
    }

    let mut ordered: Vec<SessionRowView> = rows.into_values().collect();
    ordered.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.updated_at.unwrap_or(0).cmp(&a.updated_at.unwrap_or(0)))
            .then_with(|| a.session_id.as_str().cmp(b.session_id.as_str()))
    });

    let active_key = project_key(active_project_path);
    let mut grouped: BTreeMap<String, ProjectGroupView> = BTreeMap::new();
    for row in ordered {
        let norm_path = normalize_project_path(row.project_path.as_deref());
        let is_scratch = norm_path.is_none();
        let key = project_key(row.project_path.as_deref());
        let is_active_project = !is_scratch && active_key != "__no_project__" && key == active_key;
        let updated = row.updated_at.unwrap_or(0);
        let label_hint = if is_active_project {
            active_project_name.or(row.project_name.as_deref())
        } else {
            row.project_name.as_deref()
        };

        let entry = grouped
            .entry(key.clone())
            .or_insert_with(|| ProjectGroupView {
                key,
                label: if is_scratch {
                    "No Project".to_string()
                } else {
                    project_label(row.project_path.as_deref(), label_hint)
                },
                project_path: row.project_path.clone(),
                is_active_project,
                is_scratch,
                sessions: Vec::new(),
                latest_updated_at: updated,
            });
        if updated > entry.latest_updated_at {
            entry.latest_updated_at = updated;
        }
        entry.sessions.push(row);
    }

    let mut groups: Vec<ProjectGroupView> = grouped.into_values().collect();
    groups.sort_by(|a, b| {
        b.is_active_project
            .cmp(&a.is_active_project)
            .then_with(|| a.is_scratch.cmp(&b.is_scratch))
            .then_with(|| b.latest_updated_at.cmp(&a.latest_updated_at))
            .then_with(|| a.label.cmp(&b.label))
    });
    groups
}

/// Filter project-grouped sessions by case-insensitive substring match against
/// session title or project label/path.
pub fn filter_project_groups(groups: Vec<ProjectGroupView>, query: &str) -> Vec<ProjectGroupView> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return groups;
    }
    groups
        .into_iter()
        .filter_map(|mut group| {
            let group_matches = group.label.to_ascii_lowercase().contains(&q)
                || group
                    .project_path
                    .as_deref()
                    .is_some_and(|p| p.to_ascii_lowercase().contains(&q));
            if !group_matches {
                group
                    .sessions
                    .retain(|row| row.title.to_ascii_lowercase().contains(&q));
            }
            (!group.sessions.is_empty()).then_some(group)
        })
        .collect()
}
