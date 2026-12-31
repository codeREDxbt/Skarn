use super::*;

mod level1_list;
mod level2_flyout;

pub(super) struct ModelPickerContext {
    t: StudioTheme,
    is_dark: bool,
    narrow: bool,
    planes: Vec<PlaneDescriptor>,
    models: Vec<skarn_protocol::ModelDto>,
    active_plane: PlaneDescriptor,
    active_gateway_pid: String,
    active_id: Option<String>,
    active_effort: Option<String>,
    reasoning_options: Vec<crate::runtime_bridge::ReasoningLevelOption>,
    plane_updates_checking: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum ModelFlyoutTarget {
    Plane(skarn_protocol::PlaneId),
    Provider(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct SwitcherModelRow {
    pub(super) id: String,
    pub(super) display_name: String,
    tier_tag: Option<&'static str>,
    pub(super) builder_brand: BrandId,
    /// Ordered `(effort_id, exact_model_slug)` pairs when a live plane model
    /// exposes multiple effort tiers (e.g. `low` / `medium` / `high` / `xhigh`).
    pub(super) effort_variants: Vec<(String, String)>,
}

const LEVEL1_WIDTH_PX: f32 = 252.0;
const LEVEL2_WIDTH_PX: f32 = 288.0;
const FLYOUT_GAP_PX: f32 = 4.0;
const QUICK_SEARCH_THRESHOLD: usize = 10;

fn normalize_provider_key(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "gemini" => "google".to_string(),
        "nvidia-nim" | "nvidia_nim" | "nim" => "nvidia".to_string(),
        "local" => "ollama".to_string(),
        "x-ai" => "xai".to_string(),
        "deepseek-ai" => "deepseek".to_string(),
        "meta-llama" => "meta".to_string(),
        "mistralai" => "mistral".to_string(),
        other => other.to_string(),
    }
}

fn provider_display_label(provider_id: &str) -> &'static str {
    match normalize_provider_key(provider_id).as_str() {
        "anthropic" => "Anthropic",
        "openai" => "OpenAI",
        "google" => "Google",
        "nvidia" => "NVIDIA NIM",
        "openrouter" => "OpenRouter",
        "ollama" => "Ollama",
        "deepseek" => "DeepSeek",
        "meta" => "Meta",
        "qwen" => "Qwen",
        "mistral" => "Mistral",
        "xai" => "xAI",
        "groq" => "Groq",
        "cohere" => "Cohere",
        "perplexity" => "Perplexity",
        "custom" => "Custom",
        _ => "Skarn Native",
    }
}

pub(super) fn should_show_model_quick_search(model_count: usize) -> bool {
    model_count > QUICK_SEARCH_THRESHOLD
}

pub(super) fn should_use_narrow_single_panel(viewport_width_px: f32) -> bool {
    viewport_width_px < (LEVEL1_WIDTH_PX + FLYOUT_GAP_PX + LEVEL2_WIDTH_PX + 24.0)
}

pub(super) fn should_flip_flyout_left(trigger_left_px: f32, viewport_width_px: f32) -> bool {
    trigger_left_px + LEVEL1_WIDTH_PX + FLYOUT_GAP_PX + LEVEL2_WIDTH_PX + 12.0 > viewport_width_px
}

fn effort_display_label(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "xhigh" | "extra high" | "extra_high" | "extra-high" => "Extra High".to_string(),
        "low" => "Low".to_string(),
        "medium" | "med" => "Medium".to_string(),
        "high" => "High".to_string(),
        "minimal" | "min" => "Minimal".to_string(),
        "max" => "Max".to_string(),
        "ultra" => "Ultra".to_string(),
        "persistent" => "Persistent".to_string(),
        _ => raw.to_string(),
    }
}

fn infer_model_tier_tag(model_id: &str) -> Option<&'static str> {
    let lower = model_id.trim().to_ascii_lowercase();
    let leaf = lower.rsplit_once('/').map(|(_, l)| l).unwrap_or(&lower);
    if leaf.contains("flash")
        || leaf.contains("mini")
        || leaf.contains("haiku")
        || leaf.contains("nano")
    {
        Some("Fast")
    } else if leaf.contains("opus") || leaf.contains("ultra") {
        Some("Deep")
    } else if leaf.starts_with("o1")
        || leaf.starts_with("o3")
        || leaf.starts_with("o4")
        || leaf.contains("-r1")
        || leaf.contains("reasoner")
        || leaf.contains("thinking")
        || leaf.ends_with("-pro")
    {
        Some("Reasoning")
    } else if leaf.contains("coder")
        || leaf.contains("codex")
        || leaf.contains("codestral")
        || leaf.contains("devstral")
    {
        Some("Coding")
    } else {
        None
    }
}

fn effort_sort_rank(effort: &str) -> u8 {
    match effort.to_ascii_lowercase().as_str() {
        "minimal" => 0,
        "low" => 1,
        "medium" | "med" => 2,
        "high" => 3,
        "xhigh" => 4,
        "max" => 5,
        "ultra" => 6,
        "persistent" => 7,
        _ => 10,
    }
}

fn short_effort_label(effort: &str) -> String {
    match effort.to_ascii_lowercase().as_str() {
        "minimal" => "Min".to_owned(),
        "low" => "Low".to_owned(),
        "medium" | "med" => "Med".to_owned(),
        "high" => "High".to_owned(),
        "xhigh" => "XHigh".to_owned(),
        "max" => "Max".to_owned(),
        "ultra" => "Ultra".to_owned(),
        "persistent" => "Persist".to_owned(),
        other => {
            let mut cs = other.chars();
            match cs.next() {
                Some(c) => {
                    let mut s = c.to_uppercase().to_string();
                    s.push_str(cs.as_str());
                    s
                }
                None => String::new(),
            }
        }
    }
}

fn plane_brand_fallback(kind: PlaneKind) -> Option<&'static str> {
    match kind {
        PlaneKind::AntigravityAcp => Some("antigravity"),
        PlaneKind::ClaudeAgentCli => Some("claude"),
        PlaneKind::CodexAppServer => Some("openai"),
        PlaneKind::GeminiCliAcp => Some("gemini"),
        _ => None,
    }
}

/// Group live discovered plane models sharing a `base_id` into one clean row
/// with ordered effort variants so Composer Level 2 avoids duplicate slug clutter
/// while forwarding the exact slug expected by the CLI/ACP server.
fn group_live_plane_models(
    kind: PlaneKind,
    models: &[skarn_protocol::PlaneModelOptionDto],
) -> Vec<SwitcherModelRow> {
    let fallback = plane_brand_fallback(kind);
    let mut rows: Vec<SwitcherModelRow> = Vec::new();
    let mut group_idx: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();

    for m in models {
        if let (Some(base), Some(effort)) = (m.base_id.as_deref(), m.effort.as_deref()) {
            let key = base.to_ascii_lowercase();
            if let Some(&idx) = group_idx.get(&key) {
                if !rows[idx]
                    .effort_variants
                    .iter()
                    .any(|(e, _)| e.eq_ignore_ascii_case(effort))
                {
                    rows[idx]
                        .effort_variants
                        .push((effort.to_owned(), m.id.clone()));
                }
                continue;
            }
            let display_name = skarn_runtime::humanize_model_slug(base);
            let idx = rows.len();
            group_idx.insert(key, idx);
            rows.push(SwitcherModelRow {
                id: m.id.clone(),
                display_name,
                tier_tag: infer_model_tier_tag(base),
                builder_brand: brand_for_model(&m.id, fallback),
                effort_variants: vec![(effort.to_owned(), m.id.clone())],
            });
        } else {
            rows.push(SwitcherModelRow {
                id: m.id.clone(),
                display_name: m.display_name.clone(),
                tier_tag: infer_model_tier_tag(&m.id),
                builder_brand: brand_for_model(&m.id, fallback),
                effort_variants: Vec::new(),
            });
        }
    }

    for row in &mut rows {
        if row.effort_variants.len() > 1 {
            row.effort_variants
                .sort_by_key(|(e, _)| effort_sort_rank(e));
            // Prefer `high` or `medium` as the default slug when selecting the family row.
            if let Some((_, slug)) = row
                .effort_variants
                .iter()
                .find(|(e, _)| e.eq_ignore_ascii_case("high"))
                .or_else(|| {
                    row.effort_variants
                        .iter()
                        .find(|(e, _)| e.eq_ignore_ascii_case("medium"))
                })
                .or_else(|| row.effort_variants.first())
            {
                row.id = slug.clone();
            }
        } else {
            row.effort_variants.clear();
        }
    }

    rows
}

pub(super) fn plane_model_entries(desc: &PlaneDescriptor) -> Vec<SwitcherModelRow> {
    if !desc.models.is_empty() {
        return group_live_plane_models(desc.kind, &desc.models);
    }
    let aliases = skarn_runtime::evergreen_plane_model_aliases(&desc.id);
    if !aliases.is_empty() {
        return group_live_plane_models(desc.kind, &aliases);
    }
    Vec::new()
}

pub(super) fn scoped_models_for_target(
    target: &ModelFlyoutTarget,
    planes: &[PlaneDescriptor],
    byok_models: &[skarn_protocol::ModelDto],
    active_gateway_pid: &str,
) -> (Vec<SwitcherModelRow>, Option<String>) {
    match target {
        ModelFlyoutTarget::Plane(pid) => {
            let Some(plane) = planes.iter().find(|p| &p.id == pid) else {
                return (
                    Vec::new(),
                    Some("Execution plane not registered.".to_string()),
                );
            };
            if !plane.available {
                return (Vec::new(), Some(plane_cli_hint(plane.kind).to_string()));
            }
            if plane.auth_state == skarn_protocol::PlaneAuthState::AuthRequired {
                return (
                    Vec::new(),
                    Some(format!(
                        "Sign in to load your {} models.",
                        plane_display_label(plane)
                    )),
                );
            }
            let models = plane_model_entries(plane);
            if models.is_empty() {
                (
                    Vec::new(),
                    Some(format!(
                        "Click refresh (↻) to load live {} models.",
                        plane_display_label(plane)
                    )),
                )
            } else {
                (models, None)
            }
        }
        ModelFlyoutTarget::Provider(pid) => {
            let norm_target = normalize_provider_key(pid);
            let norm_active = normalize_provider_key(active_gateway_pid);
            if norm_target == norm_active && !byok_models.is_empty() {
                let rows = byok_models
                    .iter()
                    .map(|m| SwitcherModelRow {
                        id: m.id.clone(),
                        display_name: model_display_name_in_group(&m.id, &m.display_name),
                        tier_tag: infer_model_tier_tag(&m.id),
                        builder_brand: brand_for_model(&m.id, Some(&norm_target)),
                        effort_variants: Vec::new(),
                    })
                    .collect();
                return (rows, None);
            }
            let matched: Vec<SwitcherModelRow> = byok_models
                .iter()
                .filter(|m| {
                    let grp = normalize_provider_key(&model_provider_group(&m.id, &m.display_name));
                    grp == norm_target
                })
                .map(|m| SwitcherModelRow {
                    id: m.id.clone(),
                    display_name: model_display_name_in_group(&m.id, &m.display_name),
                    tier_tag: infer_model_tier_tag(&m.id),
                    builder_brand: brand_for_model(&m.id, Some(&norm_target)),
                    effort_variants: Vec::new(),
                })
                .collect();
            if matched.is_empty() {
                (
                    Vec::new(),
                    Some("Not configured · add key in Settings".to_string()),
                )
            } else {
                (matched, None)
            }
        }
    }
}
pub(super) fn plane_setup_detail(kind: PlaneKind, auth_required: bool) -> String {
    if auth_required {
        let name = match kind {
            PlaneKind::AntigravityAcp => "Antigravity",
            PlaneKind::ClaudeAgentCli => "Claude Agent",
            PlaneKind::CodexAppServer => "Codex",
            PlaneKind::GeminiCliAcp => "Gemini CLI",
            _ => "this plane",
        };
        return format!("Sign in to load your {name} models.");
    }
    match kind {
        PlaneKind::AntigravityAcp => {
            "Not installed · install Antigravity CLI, then sign in.".to_owned()
        }
        PlaneKind::ClaudeAgentCli => {
            "Not installed · install Claude Agent CLI, then sign in.".to_owned()
        }
        PlaneKind::CodexAppServer => "Not installed · install Codex CLI, then sign in.".to_owned(),
        PlaneKind::GeminiCliAcp => "Not installed · install Gemini CLI, then sign in.".to_owned(),
        PlaneKind::NativeSkarn => "Built-in".to_owned(),
        _ => "Not installed · install CLI and sign in.".to_owned(),
    }
}

/// Returns `true` strictly when the Level 2 flyout target matches the currently
/// active execution plane/provider so the Effort bar never mutates a different model.
pub(super) fn effort_bar_targets_active(
    target: &ModelFlyoutTarget,
    active_plane_id: &skarn_protocol::PlaneId,
    active_gateway_pid: &str,
) -> bool {
    match target {
        ModelFlyoutTarget::Plane(pid) => pid == active_plane_id,
        ModelFlyoutTarget::Provider(pid) => {
            active_plane_id.is_native_skarn()
                && pid.trim().eq_ignore_ascii_case(active_gateway_pid.trim())
        }
    }
}

impl ComposerView {
    pub(super) fn open_model_switcher_default(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (active_plane, active_gateway_pid, planes, byok_models) =
            self.bridge.read_with(cx, |b, _| {
                (
                    b.active_session_plane(),
                    b.inferred_gateway_provider_id(),
                    b.available_planes(),
                    b.available_models(),
                )
            });
        let target = if !active_plane.id.is_native_skarn() {
            ModelFlyoutTarget::Plane(active_plane.id)
        } else {
            ModelFlyoutTarget::Provider(normalize_provider_key(&active_gateway_pid))
        };
        let (scoped, _) =
            scoped_models_for_target(&target, &planes, &byok_models, &active_gateway_pid);
        self.model_search_query.clear();
        self.model_flyout_target = Some(target);
        self.model_flyout_narrow_in_level2 = false;
        let show_search = should_show_model_quick_search(scoped.len());
        self.model_search_input.update(cx, |inp, cx| {
            inp.set_value("", cx);
            if show_search {
                inp.focus(window, cx);
            }
        });
        if !show_search {
            window.focus(&self.focus_handle, cx);
        }
        self.model_list_scroll.set_offset(point(px(0.0), px(0.0)));
        self.set_active_popover(Some(ActivePopover::Model), cx.reduce_motion());
    }

    pub(super) fn render_model_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme(cx);
        let is_dark = !self.bridge.read(cx).theme_variant.is_light();
        let open = self.active_popover == Some(ActivePopover::Model);
        let (
            models,
            active_display_name,
            active_id,
            planes,
            active_plane,
            active_gateway_pid,
            reasoning_cap,
            active_effort,
            plane_updates_checking,
        ) = self.bridge.read_with(cx, |b, _| {
            let active_name = b.active_model_ref().map(|m| m.display_name.clone());
            let (models, planes) = if open {
                (b.available_models(), b.available_planes())
            } else {
                (Vec::new(), Vec::new())
            };
            (
                models,
                active_name,
                b.effective_model_id(),
                planes,
                b.active_session_plane(),
                b.inferred_gateway_provider_id(),
                b.active_reasoning_capability(),
                b.active_reasoning_effort(),
                b.is_plane_updates_checking(),
            )
        });
        let active_plane_is_external = !active_plane.id.is_native_skarn();
        let active_plane_fallback = match active_plane.kind {
            PlaneKind::AntigravityAcp => Some("antigravity"),
            PlaneKind::ClaudeAgentCli => Some("claude"),
            PlaneKind::CodexAppServer => Some("openai"),
            PlaneKind::GeminiCliAcp => Some("gemini"),
            _ => Some(active_gateway_pid.as_str()),
        };
        let trigger_brand = active_id
            .as_deref()
            .map(|id| brand_for_model(id, active_plane_fallback))
            .unwrap_or_else(|| {
                if active_plane_is_external {
                    brand_for_plane(active_plane.kind)
                } else {
                    brand_for_provider(&active_gateway_pid)
                }
            });

        let full_label = active_display_name
            .or_else(|| {
                active_id.as_deref().and_then(|id| {
                    if active_plane_is_external {
                        active_plane
                            .models
                            .iter()
                            .find(|m| m.id == id)
                            .map(|m| m.display_name.clone())
                            .or_else(|| {
                                plane_model_entries(&active_plane)
                                    .into_iter()
                                    .find(|m| {
                                        m.id == id || m.effort_variants.iter().any(|(_, s)| s == id)
                                    })
                                    .map(|m| m.display_name)
                            })
                    } else {
                        None
                    }
                })
            })
            .or_else(|| active_id.clone())
            .unwrap_or_else(|| "Select model".to_string());
        let trigger_label = leaf_model_label(&full_label).to_string();

        let reasoning_options = if reasoning_cap.kind != ReasoningKindDto::None {
            visible_reasoning_levels(&reasoning_cap)
        } else {
            Vec::new()
        };
        let secondary_label: Option<String> = if !reasoning_options.is_empty() {
            active_effort
                .as_deref()
                .and_then(|id| {
                    reasoning_options
                        .iter()
                        .find(|o| o.id.eq_ignore_ascii_case(id))
                        .map(|o| {
                            if self.compact {
                                compact_reasoning_label(&o.label)
                            } else {
                                effort_display_label(&o.label)
                            }
                        })
                })
                .or_else(|| {
                    if active_plane_is_external {
                        Some(plane_display_label(&active_plane).to_string())
                    } else {
                        None
                    }
                })
        } else if active_plane_is_external {
            Some(plane_display_label(&active_plane).to_string())
        } else {
            None
        };

        let trigger_bounds_sink = self.model_trigger_bounds.clone();
        if !open {
            self.model_level1_bounds.set(None);
            self.model_level2_bounds.set(None);
        }
        #[cfg(test)]
        let bounds_sink = self.last_footer_bounds.clone();

        div()
            .id("composer-model-picker-root")
            .relative()
            .min_w_0()
            .flex_shrink(1.0)
            .child(
                div()
                    .id("composer-model-trigger")
                    .debug_selector(|| "composer-model-trigger".to_string())
                    .relative()
                    .h(px(CONTROL_H_MD))
                    .px(px(if self.compact { 4.0 } else { 8.0 }))
                    .min_w_0()
                    .max_w(px(if self.compact { 176.0 } else { 300.0 }))
                    .overflow_hidden()
                    .rounded(px(RADIUS_SM))
                    .when(open, |el| el.bg(t.surface_hover))
                    .hover(|s| s.bg(t.surface_hover))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .text_size(px(TYPE_META))
                    .text_color(t.ink_primary)
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        if this.active_popover != Some(ActivePopover::Model) {
                            this.open_model_switcher_default(window, cx);
                        } else {
                            this.set_active_popover(None, cx.reduce_motion());
                        }
                        cx.notify();
                    }))
                    .child(
                        gpui::canvas(
                            move |b, _, _| {
                                trigger_bounds_sink.set(Some(b));
                                #[cfg(test)]
                                {
                                    bounds_sink.borrow_mut().model = Some(b);
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0()
                        .size_full(),
                    )
                    .child(render_brand_icon(trigger_brand, BRAND_SM, is_dark))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.ink_primary)
                            .child(trigger_label),
                    )
                    .when_some(secondary_label, |el, sec| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.ink_muted)
                                .child(sec),
                        )
                    })
                    .child(div().flex_shrink_0().flex().items_center().child(icon(
                        if open {
                            StudioIcon::ChevronUp
                        } else {
                            StudioIcon::ChevronDown
                        },
                        ICON_SM,
                        t.ink_muted,
                    ))),
            )
            .when(open, |el| {
                let viewport_w = f32::from(window.viewport_size().width);
                let narrow = should_use_narrow_single_panel(viewport_w);
                let trigger_left = self
                    .model_trigger_bounds
                    .get()
                    .map(|b| f32::from(b.left()))
                    .unwrap_or(0.0);
                let flip_left = !narrow && should_flip_flyout_left(trigger_left, viewport_w);

                let focused_target = self.model_flyout_target.clone();
                let show_level1 = !narrow || !self.model_flyout_narrow_in_level2;
                let show_level2 =
                    focused_target.is_some() && (!narrow || self.model_flyout_narrow_in_level2);
                if !show_level1 {
                    self.model_level1_bounds.set(None);
                }
                if !show_level2 {
                    self.model_level2_bounds.set(None);
                }

                let picker = ModelPickerContext {
                    t,
                    is_dark,
                    narrow,
                    planes,
                    models,
                    active_plane,
                    active_gateway_pid,
                    active_id,
                    active_effort,
                    reasoning_options,
                    plane_updates_checking,
                };
                let level1_panel = self.render_model_level1(&picker, focused_target.as_ref(), cx);
                let level2_panel = focused_target
                    .as_ref()
                    .map(|target| self.render_model_level2(&picker, target, cx));

                el.child(
                    div().absolute().top_0().left_0().child(
                        deferred(
                            anchored()
                                .anchor(Anchor::BottomLeft)
                                .offset(point(px(0.0), px(-6.0)))
                                .snap_to_window_with_margin(px(8.0))
                                .child(
                                    div()
                                        .id("composer-model-popover")
                                        .debug_selector(|| "composer-model-popover".to_string())
                                        .flex()
                                        .flex_row()
                                        .when(flip_left, |row| row.flex_row_reverse())
                                        .items_start()
                                        .gap(px(FLYOUT_GAP_PX))
                                        .when(show_level1, |row| row.child(level1_panel))
                                        .when(show_level2, |row| {
                                            row.when_some(level2_panel, |r, p| r.child(p))
                                        }),
                                ),
                        )
                        .priority(30),
                    ),
                )
            })
    }
}
