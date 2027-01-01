use super::*;

/// Provider-genuine reasoning level option shown in the composer footer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReasoningLevelOption {
    pub id: String,
    pub label: String,
    pub is_default: bool,
}

fn format_reasoning_label(level: &str) -> String {
    match level.trim().to_ascii_lowercase().as_str() {
        "none" | "off" | "disabled" => "Off".to_string(),
        "enabled" => "On".to_string(),
        "minimal" => "Minimal".to_string(),
        "low" => "Low".to_string(),
        "medium" => "Medium".to_string(),
        "high" => "High".to_string(),
        "xhigh" => "XHigh".to_string(),
        "max" => "Max".to_string(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => "Default".to_string(),
            }
        }
    }
}

/// Filter strictly to provider-allowed reasoning levels. Returns an empty `Vec`
/// when `capability.kind == ReasoningKindDto::None` (picker MUST stay hidden).
pub fn visible_reasoning_levels(capability: &ReasoningCapabilityDto) -> Vec<ReasoningLevelOption> {
    if capability.kind == ReasoningKindDto::None {
        return Vec::new();
    }

    let raw_levels: Vec<String> = match capability.kind {
        ReasoningKindDto::None => Vec::new(),
        ReasoningKindDto::Toggle => {
            if capability.mandatory {
                vec!["enabled".to_string()]
            } else if capability.supported_levels.is_empty() {
                vec!["disabled".to_string(), "enabled".to_string()]
            } else {
                capability.supported_levels.clone()
            }
        }
        ReasoningKindDto::Levels | ReasoningKindDto::Budget => capability
            .supported_levels
            .iter()
            .filter(|lvl| {
                let lower = lvl.trim().to_ascii_lowercase();
                if lower.is_empty() {
                    return false;
                }
                if capability.mandatory && matches!(lower.as_str(), "none" | "off" | "disabled") {
                    return false;
                }
                true
            })
            .cloned()
            .collect(),
    };

    let default_lower = capability
        .default_level
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase());

    raw_levels
        .into_iter()
        .map(|id| {
            let lower = id.trim().to_ascii_lowercase();
            ReasoningLevelOption {
                is_default: default_lower.as_deref() == Some(lower.as_str()),
                label: format_reasoning_label(&id),
                id,
            }
        })
        .collect()
}

/// Convert protocol `ReasoningCapabilityDto` <-> `skarn_ai::ReasoningCapability` and
/// resolve a requested effort against genuine model support.
pub fn resolve_effective_reasoning_effort(
    requested: Option<&str>,
    capability: &ReasoningCapabilityDto,
) -> Option<String> {
    if capability.kind == ReasoningKindDto::None {
        return None;
    }
    // Preserve exact model-advertised levels (e.g. Codex `ultra`, `persistent`)
    // before falling back to `skarn_ai`'s REST API effort table.
    if let Some(req) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(matched) = capability
            .supported_levels
            .iter()
            .find(|lvl| lvl.eq_ignore_ascii_case(req))
        {
            return Some(matched.clone());
        }
    }
    let ai_cap = skarn_ai::ReasoningCapability {
        kind: match capability.kind {
            ReasoningKindDto::None => skarn_ai::ReasoningKind::None,
            ReasoningKindDto::Toggle => skarn_ai::ReasoningKind::Toggle,
            ReasoningKindDto::Levels => skarn_ai::ReasoningKind::Levels,
            ReasoningKindDto::Budget => skarn_ai::ReasoningKind::Budget,
        },
        supported_levels: capability.supported_levels.clone(),
        default_level: capability.default_level.clone(),
        mandatory: capability.mandatory,
        supports_custom_passthrough: capability.supports_custom_passthrough,
    };
    if let Some(resolved) = skarn_ai::resolve_effort_for_capability(requested, &ai_cap) {
        return Some(resolved);
    }
    let options = visible_reasoning_levels(capability);
    options
        .iter()
        .find(|o| o.is_default)
        .or_else(|| options.iter().find(|o| o.id.eq_ignore_ascii_case("medium")))
        .or_else(|| options.first())
        .map(|o| o.id.clone())
}

/// Threshold tone for the compact Context Window Indicator (`neutral` | `warn` | `danger`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContextTone {
    Neutral,
    Warn,
    Danger,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContextWindowMetrics {
    pub used_tokens: u64,
    pub main_thread_tokens: u64,
    pub subagent_count: usize,
    pub subagent_offloaded_tokens: u64,
    pub context_window: u64,
    pub percent_rounded: u64,
    pub header_summary: String,
    pub tone: ContextTone,
    pub system_tokens: u64,
    pub system_and_rules_tokens: u64,
    pub tools_tokens: u64,
    pub messages_tokens: u64,
    pub attachments_tokens: u64,
    pub auto_compact_buffer_tokens: u64,
    pub free_space_tokens: u64,
    pub threshold_pct: u64,
    pub is_estimated: bool,
    pub can_compact: bool,
}

fn split_system_tokens(
    total_sys: u64,
    usage: Option<&skarn_protocol::ContextWindowUsageDto>,
) -> (u64, u64) {
    if let Some(u) = usage {
        if u.system_and_rules_tokens > 0 || u.tools_tokens > 0 {
            if u.system_and_rules_tokens + u.tools_tokens == total_sys || total_sys == 0 {
                return (u.system_and_rules_tokens, u.tools_tokens);
            }
            let sr = u.system_and_rules_tokens.min(total_sys);
            return (sr, total_sys.saturating_sub(sr));
        }
    }
    if total_sys == 0 {
        return (0, 0);
    }
    let sys_rules = total_sys.min(400);
    (sys_rules, total_sys.saturating_sub(sys_rules))
}

fn estimate_chars_to_tokens(chars: usize) -> u64 {
    (chars as u64).div_ceil(4)
}

/// Deterministic live estimate of tokens offloaded to subagents in a session.
pub fn estimate_subagent_offloaded_tokens(
    subagents: &[skarn_protocol::SubagentSnapshotDto],
) -> u64 {
    let mut total_chars = 0usize;
    for sa in subagents {
        if let skarn_protocol::SubagentActivityDto::Started { mission, .. } = &sa.started {
            total_chars += mission.chars().count();
        }
        for ev in &sa.timeline {
            match ev {
                skarn_protocol::SubagentActivityDto::Delta { text, .. } => {
                    total_chars += text.chars().count();
                }
                skarn_protocol::SubagentActivityDto::ToolCallStarted {
                    tool_name,
                    args_json,
                    ..
                } => {
                    total_chars += tool_name.chars().count() + args_json.chars().count();
                }
                skarn_protocol::SubagentActivityDto::ToolResult { result_summary, .. } => {
                    total_chars += result_summary.chars().count();
                }
                skarn_protocol::SubagentActivityDto::Started { mission, .. } => {
                    total_chars += mission.chars().count();
                }
                skarn_protocol::SubagentActivityDto::StateChanged { .. } => {}
            }
        }
        if let Some(done) = &sa.completed {
            total_chars += done.final_message.chars().count();
        }
    }
    estimate_chars_to_tokens(total_chars)
}

/// Combine provider-reported usage with a deterministic live estimate covering
/// system prompt, conversation history, tool outputs, and streaming deltas so
/// the context ring and `%` readout never stay frozen at `0%` mid-turn or on
/// gateways that omit usage fields.
pub fn compute_live_context_metrics(
    session: Option<&AgentSessionLiveDto>,
    fallback_window: Option<u32>,
    in_flight: bool,
) -> ContextWindowMetrics {
    let Some(session) = session else {
        return compute_context_metrics(None, fallback_window, in_flight);
    };
    let usage = session.context_usage.as_ref();
    let base_window = usage
        .map(|u| u.context_window)
        .filter(|&w| w > 0)
        .or_else(|| fallback_window.map(u64::from).filter(|&w| w > 0))
        .unwrap_or(0);
    let threshold_ratio = usage
        .map(|u| u.compaction_threshold_ratio)
        .filter(|r| r.is_finite() && *r > 0.0)
        .unwrap_or(0.85);

    // Deterministic system/tool prompt baseline even when gateway/runtime has not reported usage.
    let base_system_tokens = usage
        .map(|u| u.system_and_tools_tokens)
        .filter(|&t| t > 0)
        .unwrap_or(match session.mode {
            AgentModeDto::ReadOnly => 1_200,
            _ => 2_200,
        });

    let mut seen_msg_ids: HashSet<&str> = HashSet::new();
    let mut history_chars = 0usize;
    let mut est_attachments_tokens = usage.map(|u| u.attachments_tokens).unwrap_or(0);
    let has_usage_attachments = usage.is_some_and(|u| u.attachments_tokens > 0);
    for msg in &session.messages {
        seen_msg_ids.insert(msg.message_id.as_str());
        history_chars += msg.text.chars().count() + 12;
        if !has_usage_attachments {
            est_attachments_tokens += (msg.images.len() as u64) * 256;
            let mention_chars: usize = msg
                .context_mentions
                .iter()
                .map(|m| {
                    m.label.chars().count()
                        + m.path.as_deref().unwrap_or("").chars().count()
                        + m.metadata.as_deref().unwrap_or("").chars().count()
                        + m.content.as_deref().unwrap_or("").chars().count()
                        + 16
                })
                .sum();
            est_attachments_tokens += estimate_chars_to_tokens(mention_chars);
        }
    }

    // Include live uncommitted streaming deltas and tool call/result payloads.
    let mut live_msg_latest: HashMap<String, usize> = HashMap::new();
    let mut live_tool_chars = 0usize;
    for entry in &session.timeline {
        match &entry.event {
            AgentTimelineEventDto::Message(m) => {
                if !seen_msg_ids.contains(m.message_id.as_str()) {
                    live_msg_latest
                        .insert(m.message_id.as_str().to_string(), m.text.chars().count());
                }
            }
            AgentTimelineEventDto::ChatCompleted(done) => {
                if !seen_msg_ids.contains(done.message_id.as_str()) && !done.text.is_empty() {
                    live_msg_latest.insert(
                        done.message_id.as_str().to_string(),
                        done.text.chars().count(),
                    );
                }
            }
            AgentTimelineEventDto::ToolCallStarted(tc) => {
                live_tool_chars += tc.tool_name.chars().count() + tc.args_json.chars().count() + 16;
            }
            AgentTimelineEventDto::ToolResult(tr) => {
                live_tool_chars += tr.result_summary.chars().count() + 16;
            }
            AgentTimelineEventDto::ChatFailed(_) | AgentTimelineEventDto::AgentTurnDone(_) => {}
        }
    }
    let live_delta_chars: usize = live_msg_latest.values().sum();
    let live_messages_tokens =
        estimate_chars_to_tokens(history_chars + live_delta_chars + live_tool_chars);

    let has_activity = !session.messages.is_empty()
        || !session.timeline.is_empty()
        || !session.subagents.is_empty()
        || in_flight;
    let est_system_tokens = if has_activity { base_system_tokens } else { 0 };
    let est_total = est_system_tokens
        .saturating_add(live_messages_tokens)
        .saturating_add(est_attachments_tokens);

    let provider_used = usage.map(|u| u.used_tokens).unwrap_or(0);
    let provider_exact = usage.is_some_and(|u| !u.is_estimated && u.used_tokens > 0);
    let (used_tokens, system_and_tools_tokens, messages_tokens, attachments_tokens, is_estimated) =
        if provider_exact && (!in_flight || provider_used >= est_total) {
            let sys = usage
                .map(|u| u.system_and_tools_tokens)
                .unwrap_or(est_system_tokens);
            let att = usage
                .map(|u| u.attachments_tokens)
                .unwrap_or(est_attachments_tokens);
            let msgs = usage
                .map(|u| u.messages_tokens)
                .unwrap_or_else(|| provider_used.saturating_sub(sys).saturating_sub(att));
            (provider_used, sys, msgs, att, false)
        } else if provider_used > est_total {
            let sys = usage
                .map(|u| u.system_and_tools_tokens)
                .unwrap_or(est_system_tokens);
            let att = usage
                .map(|u| u.attachments_tokens)
                .unwrap_or(est_attachments_tokens);
            let msgs = usage
                .map(|u| u.messages_tokens)
                .unwrap_or_else(|| provider_used.saturating_sub(sys).saturating_sub(att));
            (
                provider_used,
                sys,
                msgs,
                att,
                usage.is_none_or(|u| u.is_estimated),
            )
        } else {
            (
                est_total,
                est_system_tokens,
                live_messages_tokens,
                est_attachments_tokens,
                true,
            )
        };

    let subagent_count = session.subagents.len();
    let subagent_offloaded_tokens = estimate_subagent_offloaded_tokens(&session.subagents);

    let (sr_tokens, tools_tok) = split_system_tokens(system_and_tools_tokens, usage);
    let mut metrics = compute_context_metrics(
        Some(&skarn_protocol::ContextWindowUsageDto {
            used_tokens,
            context_window: base_window,
            compaction_threshold_ratio: threshold_ratio,
            system_and_tools_tokens,
            system_and_rules_tokens: sr_tokens,
            tools_tokens: tools_tok,
            messages_tokens,
            attachments_tokens,
            is_estimated,
        }),
        fallback_window,
        in_flight,
    );
    if used_tokens == 0 {
        let (idle_sr, idle_tools) = split_system_tokens(base_system_tokens, usage);
        metrics.system_and_rules_tokens = idle_sr;
        metrics.tools_tokens = idle_tools;
    }
    metrics.main_thread_tokens = used_tokens;
    metrics.subagent_count = subagent_count;
    metrics.subagent_offloaded_tokens = subagent_offloaded_tokens;
    metrics
}

pub fn format_compact_tokens(tokens: u64) -> String {
    if tokens < 1_000 {
        return tokens.to_string();
    }
    if tokens < 100_000 {
        let formatted = format!("{:.1}", (tokens as f64) / 1_000.0);
        let trimmed = formatted.strip_suffix(".0").unwrap_or(&formatted);
        return format!("{trimmed}k");
    }
    if tokens < 1_000_000 {
        return format!("{}k", (tokens + 500) / 1_000);
    }
    let formatted = format!("{:.2}", (tokens as f64) / 1_000_000.0);
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    format!("{trimmed}M")
}

pub fn compute_context_metrics(
    usage: Option<&skarn_protocol::ContextWindowUsageDto>,
    fallback_window: Option<u32>,
    in_flight: bool,
) -> ContextWindowMetrics {
    let context_window = usage
        .map(|u| u.context_window)
        .filter(|&w| w > 0)
        .or_else(|| fallback_window.map(u64::from).filter(|&w| w > 0))
        .unwrap_or(0);
    let used_tokens = usage.map(|u| u.used_tokens).unwrap_or(0);
    let ratio_threshold = usage
        .map(|u| u.compaction_threshold_ratio)
        .filter(|r| r.is_finite() && *r > 0.0)
        .unwrap_or(0.85);
    let ratio = if context_window > 0 {
        (used_tokens as f64) / (context_window as f64)
    } else {
        0.0
    };
    let tone = if context_window == 0 {
        ContextTone::Neutral
    } else if ratio >= f64::from(ratio_threshold) {
        ContextTone::Danger
    } else if ratio >= 0.70 {
        ContextTone::Warn
    } else {
        ContextTone::Neutral
    };
    let raw_pct = ratio * 100.0;
    let percent_rounded = raw_pct.round() as u64;
    let precise_pct_raw = format!("{raw_pct:.1}");
    let precise_pct = precise_pct_raw
        .strip_suffix(".0")
        .unwrap_or(&precise_pct_raw);
    let is_estimated = usage.map(|u| u.is_estimated).unwrap_or(true);
    let approx = if is_estimated { "~" } else { "" };
    let header_summary = if used_tokens == 0 && context_window == 0 {
        "—".to_string()
    } else if context_window == 0 {
        format!("{approx}{} used", format_compact_tokens(used_tokens))
    } else if used_tokens == 0 {
        format!(
            "No tokens used yet · {} window",
            format_compact_tokens(context_window)
        )
    } else {
        format!(
            "{approx}{} / {} · {precise_pct}%",
            format_compact_tokens(used_tokens),
            format_compact_tokens(context_window)
        )
    };

    let system_tokens = usage.map(|u| u.system_and_tools_tokens).unwrap_or(0);
    let (system_and_rules_tokens, tools_tokens) = split_system_tokens(system_tokens, usage);
    let messages_tokens = usage.map(|u| u.messages_tokens).unwrap_or(0);
    let attachments_tokens = usage.map(|u| u.attachments_tokens).unwrap_or(0);
    let auto_compact_at = ((context_window as f64) * f64::from(ratio_threshold)).round() as u64;
    let auto_compact_buffer_tokens = context_window.saturating_sub(auto_compact_at);
    let free_space_tokens = context_window.saturating_sub(used_tokens);
    let threshold_pct = (f64::from(ratio_threshold) * 100.0).round() as u64;
    let trivial = used_tokens == 0 || (messages_tokens == 0 && attachments_tokens == 0);

    ContextWindowMetrics {
        used_tokens,
        main_thread_tokens: used_tokens,
        subagent_count: 0,
        subagent_offloaded_tokens: 0,
        context_window,
        percent_rounded,
        header_summary,
        tone,
        system_tokens,
        system_and_rules_tokens,
        tools_tokens,
        messages_tokens,
        attachments_tokens,
        auto_compact_buffer_tokens,
        free_space_tokens,
        threshold_pct,
        is_estimated,
        can_compact: !in_flight && !trivial,
    }
}
