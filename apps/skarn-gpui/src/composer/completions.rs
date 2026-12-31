//! Mention and slash-command matching, navigation and acceptance.

use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SlashItemSection {
    Plane,
    Skarn,
}

#[derive(Clone, Debug)]
pub(super) struct SlashItem {
    pub(super) id: &'static str,
    pub(super) command: String,
    pub(super) title: String,
    pub(super) description: String,
    pub(super) input_hint: Option<String>,
    pub(super) badge: &'static str,
    pub(super) section: SlashItemSection,
}

fn builtin_slash_commands() -> Vec<SlashItem> {
    vec![
        SlashItem {
            id: "deepen",
            command: "/deepen".into(),
            title: "Deepen Reasoning".into(),
            description: "Set reasoning effort to high for deeper analysis".into(),
            input_hint: None,
            badge: "built-in",
            section: SlashItemSection::Skarn,
        },
        SlashItem {
            id: "compact",
            command: "/compact".into(),
            title: "Compact Thread".into(),
            description: "Compact conversation history into the active model".into(),
            input_hint: None,
            badge: "built-in",
            section: SlashItemSection::Skarn,
        },
        SlashItem {
            id: "plan",
            command: "/plan".into(),
            title: "Plan Mode".into(),
            description: "Switch permission mode to Read-only planning".into(),
            input_hint: None,
            badge: "built-in",
            section: SlashItemSection::Skarn,
        },
        SlashItem {
            id: "review",
            command: "/review".into(),
            title: "Review Changes".into(),
            description: "Insert a targeted code-review prompt".into(),
            input_hint: None,
            badge: "built-in",
            section: SlashItemSection::Skarn,
        },
        SlashItem {
            id: "new",
            command: "/new".into(),
            title: "New Thread".into(),
            description: "Start a fresh agent session".into(),
            input_hint: None,
            badge: "built-in",
            section: SlashItemSection::Skarn,
        },
    ]
}

#[cfg(test)]
pub(super) fn build_slash_items(query: &str, skills: &[SkillSourceDto]) -> Vec<SlashItem> {
    build_slash_items_with_plane(query, skills, &[], false)
}

/// Compute the flat direct-child index inside `#composer-slash-scroll` for
/// `selected_index`, accounting for the fixed `"Slash commands"` header child
/// at index `0` and any section header children (`Plane` / `Skarn`) above it.
pub(super) fn slash_scroll_child_index(items: &[SlashItem], selected_index: usize) -> usize {
    if items.is_empty() {
        return 0;
    }
    let target = selected_index.min(items.len() - 1);
    // Direct child 0 is the "Slash commands" header row.
    let mut child_ix = 1usize;
    let mut last_section: Option<SlashItemSection> = None;
    for (ix, item) in items.iter().enumerate() {
        if last_section != Some(item.section) {
            last_section = Some(item.section);
            child_ix += 1;
        }
        if ix == target {
            break;
        }
        child_ix += 1;
    }
    child_ix
}

pub(super) fn build_slash_items_with_plane(
    query: &str,
    skills: &[SkillSourceDto],
    plane_commands: &[skarn_protocol::PlaneSlashCommand],
    is_external_plane: bool,
) -> Vec<SlashItem> {
    let mut all = Vec::new();
    let mut plane_names_lower = std::collections::HashSet::new();

    if is_external_plane {
        for cmd in plane_commands {
            let clean = cmd.name.trim().trim_start_matches('/');
            if clean.is_empty() {
                continue;
            }
            let key = clean.to_ascii_lowercase();
            if !plane_names_lower.insert(key) {
                continue;
            }
            let input_hint = cmd
                .input_hint
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            all.push(SlashItem {
                id: "plane",
                command: format!("/{clean}"),
                title: clean.to_owned(),
                description: cmd.description.trim().to_owned(),
                input_hint,
                badge: "plane",
                section: SlashItemSection::Plane,
            });
        }
    }

    for builtin in builtin_slash_commands() {
        let bare = builtin.command.trim_start_matches('/').to_ascii_lowercase();
        if is_external_plane && plane_names_lower.contains(&bare) {
            continue;
        }
        all.push(builtin);
    }
    for skill in skills {
        all.push(SlashItem {
            id: "skill",
            command: format!("/skill:{}", skill.name),
            title: skill.name.clone(),
            description: skill
                .description
                .clone()
                .unwrap_or_else(|| format!("Attach workspace skill {}", skill.path)),
            input_hint: None,
            badge: "skill",
            section: SlashItemSection::Skarn,
        });
    }
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return all;
    }
    let term = q.strip_prefix('/').unwrap_or(&q);
    let mut ranked: Vec<(u8, SlashItem)> = all
        .into_iter()
        .filter_map(|item| {
            let cmd_lower = item.command.to_ascii_lowercase();
            let cmd_bare = cmd_lower.strip_prefix('/').unwrap_or(&cmd_lower);
            let title_lower = item.title.to_ascii_lowercase();
            let rank = if cmd_bare.starts_with(term) || title_lower.starts_with(term) {
                0
            } else if cmd_lower.contains(term) || title_lower.contains(term) {
                1
            } else if item.description.to_ascii_lowercase().contains(term)
                || item
                    .input_hint
                    .as_deref()
                    .is_some_and(|h| h.to_ascii_lowercase().contains(term))
            {
                2
            } else {
                return None;
            };
            Some((rank, item))
        })
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, item)| item).collect()
}

/// Detect active `@mention` token immediately before cursor.
pub(super) fn detect_at_trigger(text: &str, cursor: usize) -> Option<(usize, String)> {
    let safe_cursor = cursor.min(text.len());
    let before = &text[..safe_cursor];
    let at_pos = before.rfind('@')?;
    if at_pos > 0 {
        let prev = before[..at_pos].chars().last()?;
        if !prev.is_whitespace() && !matches!(prev, '(' | '[' | '"') {
            return None;
        }
    }
    let query = &before[at_pos + 1..];
    if query.chars().any(char::is_whitespace) {
        return None;
    }
    Some((at_pos, query.to_string()))
}

/// Detect active leading `/slash` token.
pub(super) fn detect_slash_trigger(text: &str, cursor: usize) -> Option<(usize, String)> {
    let safe_cursor = cursor.min(text.len());
    let before = &text[..safe_cursor];
    let trimmed = before.trim_start();
    if !trimmed.starts_with('/') || trimmed.contains(' ') || trimmed.contains('\n') {
        return None;
    }
    let start = before.len() - trimmed.len();
    Some((start, trimmed[1..].to_string()))
}

impl ComposerView {
    pub(super) fn refresh_completion_triggers(&mut self, cx: &mut Context<Self>) {
        let cursor = self.cursor_offset();
        let text = self.content.as_ref();

        if let Some((start, query)) = detect_at_trigger(text, cursor) {
            let items = self.bridge.read(cx).search_mentions(&query, Some(12));
            self.mention_range = Some(start..cursor);
            self.mention_query = query;
            self.mention_items = items;
            self.slash_items.clear();
            self.completion_index = 0;
            self.active_popover = Some(ActivePopover::Mention);
            return;
        }

        if let Some((_, query)) = detect_slash_trigger(text, cursor) {
            let (skills, plane_commands, is_external_plane) = self.bridge.read_with(cx, |b, _| {
                let plane = b.active_session_plane();
                (
                    b.available_skills(),
                    b.active_plane_slash_commands(),
                    !plane.id.is_native_skarn(),
                )
            });
            let items =
                build_slash_items_with_plane(&query, &skills, &plane_commands, is_external_plane);
            self.slash_query = query;
            self.slash_items = items;
            self.mention_range = None;
            self.mention_items.clear();
            self.completion_index = 0;
            self.active_popover = Some(ActivePopover::Slash);
            return;
        }

        if matches!(
            self.active_popover,
            Some(ActivePopover::Mention | ActivePopover::Slash)
        ) {
            self.set_active_popover(None, cx.reduce_motion());
        }
    }

    pub(super) fn apply_mention(
        &mut self,
        candidate: &MentionCandidateDto,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(range) = self.mention_range.clone() {
            let insert = format!("@{} ", candidate.path);
            let s = range.start.min(self.content.len());
            let e = range.end.min(self.content.len());
            let next = format!("{}{}{}", &self.content[..s], insert, &self.content[e..]);
            self.content = next.into();
            let new_cursor = s + insert.len();
            self.selected_range = new_cursor..new_cursor;
            self.selection_reversed = false;
            window.notify_text_input_changed(&self.focus_handle);
        }
        self.set_active_popover(None, cx.reduce_motion());
        cx.notify();
    }

    pub(super) fn apply_slash(
        &mut self,
        item: &SlashItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_active_popover(None, cx.reduce_motion());
        match item.id {
            "compact" => {
                self.clear_input(window);
                self.bridge.update(cx, |b, cx| b.compact_active_context(cx));
            }
            "deepen" => {
                self.clear_input(window);
                self.bridge.update(cx, |b, cx| {
                    b.set_reasoning_effort(Some("high".to_string()), cx);
                });
            }
            "plan" => {
                self.clear_input(window);
                self.bridge.update(cx, |b, cx| {
                    b.set_work_mode(ComposerWorkMode::Plan, cx);
                    b.set_permission_mode(AgentModeDto::ReadOnly, cx);
                });
            }
            "new" => {
                self.clear_input(window);
                self.bridge.update(cx, |b, cx| b.new_session(cx));
            }
            "review" => {
                let text =
                    "Review my current workspace changes for bugs, edge cases, and test gaps.";
                self.content = text.into();
                let len = text.len();
                self.selected_range = len..len;
                window.notify_text_input_changed(&self.focus_handle);
            }
            _ => {
                let insert = format!("{} ", item.command);
                self.content = insert.clone().into();
                let len = insert.len();
                self.selected_range = len..len;
                window.notify_text_input_changed(&self.focus_handle);
            }
        }
        cx.notify();
    }

    pub(super) fn accept_completion(
        &mut self,
        _: &AcceptCompletion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.active_popover {
            Some(ActivePopover::Mention) => {
                if let Some(item) = self.mention_items.get(self.completion_index).cloned() {
                    self.apply_mention(&item, window, cx);
                }
                return;
            }
            Some(ActivePopover::Slash) => {
                if let Some(item) = self.slash_items.get(self.completion_index).cloned() {
                    self.apply_slash(&item, window, cx);
                }
                return;
            }
            _ => {}
        }
        // Inside a fenced code block, Tab indents cleanly without stealing popover accept.
        if cursor_fence_state(self.content.as_ref(), self.cursor_offset()).is_some() {
            self.indent_selection_in_fence(false, window, cx);
        }
    }
}
