//! Pure-GPUI per-agent cold-start launch emblem (`AgentLaunchEmblem`).
//!
//! Dieter Rams / Studio v3 geometric motion rendered exclusively with GPUI
//! vector primitives (`canvas`, `PathBuilder`, `paint_path`, `paint_quad`).
//! - Zero external dependencies, zero GIFs, zero Lottie, zero hardcoded hex colors.
//! - Driven solely by the host view's `FrameTickClock` while `launch_state.is_some()`
//!   and `!reduce_motion`. The instant launch completes or `reduce_motion == true`,
//!   zero animation frames are requested (`0 idle` GPU draws).

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use gpui::{
    canvas, div, fill, point, px, size, Bounds, Div, InteractiveElement, ParentElement,
    PathBuilder, Pixels, Point, Rgba, SharedString, Styled, Window,
};
use skarn_protocol::{PlaneDescriptor, PlaneKind, PlaneLaunchStage};

use crate::theme::StudioTheme;

/// Period of one full ambient emblem cycle in seconds.
pub const LAUNCH_EMBLEM_PERIOD_SECS: f32 = 1.6;

/// Distinct pure-GPUI geometric emblem choreography per execution plane.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum LaunchEmblemKind {
    /// Three crisp geometric nodes lifting smoothly along an elliptical arc into vertical alignment.
    OrbitalLift,
    /// Crisp geometric 8-ray sunburst pulsing with critically damped cadence.
    RadialSunburst,
    /// Segmented concentric ring stepping smoothly like a mechanical shutter.
    PrecisionAperture,
    /// Crisp 4-point diamond oscillating smoothly along cardinal axes.
    FourPointFacet,
    /// Tight geometric Pyrite facet cadence harmonizing with `MonolithIndicator`.
    MineralPrism,
}

impl LaunchEmblemKind {
    /// Map a protocol [`PlaneKind`] to its dedicated startup emblem choreography.
    pub const fn for_plane_kind(kind: PlaneKind) -> Self {
        match kind {
            PlaneKind::AntigravityAcp => Self::OrbitalLift,
            PlaneKind::ClaudeAgentCli => Self::RadialSunburst,
            PlaneKind::CodexAppServer => Self::PrecisionAperture,
            PlaneKind::GeminiCliAcp => Self::FourPointFacet,
            PlaneKind::NativeSkarn | PlaneKind::CustomAcp => Self::MineralPrism,
            _ => Self::MineralPrism,
        }
    }
}

/// Truthful startup title for a launching execution plane.
/// Enforces `"Claude Agent"` branding (never `"Claude Code"`).
pub fn launch_title(plane: &PlaneDescriptor) -> String {
    match plane.kind {
        PlaneKind::AntigravityAcp => "Starting Antigravity…".to_owned(),
        PlaneKind::ClaudeAgentCli => "Starting Claude Agent…".to_owned(),
        PlaneKind::CodexAppServer => "Starting Codex…".to_owned(),
        PlaneKind::GeminiCliAcp => "Starting Gemini CLI…".to_owned(),
        PlaneKind::NativeSkarn => "Starting Skarn…".to_owned(),
        PlaneKind::CustomAcp => {
            let name = plane.display_name.trim();
            if name.is_empty() {
                "Starting agent…".to_owned()
            } else {
                format!("Starting {name}…")
            }
        }
        _ => {
            let name = plane.display_name.trim();
            if name.is_empty() {
                "Starting agent…".to_owned()
            } else {
                format!("Starting {name}…")
            }
        }
    }
}

/// Quiet human-readable label for a cold-start handshake stage.
pub const fn launch_stage_label(stage: PlaneLaunchStage) -> &'static str {
    stage.label()
}

/// Format elapsed launch duration for `CommitMono` tabular numerals (e.g. `1.4s`).
pub fn format_elapsed_secs(elapsed_secs: f32) -> String {
    let clamped = if elapsed_secs.is_finite() {
        elapsed_secs.max(0.0)
    } else {
        0.0
    };
    format!("{clamped:.1}s")
}

/// Combined metadata caption shown beside the launch title (e.g. `Initializing… · 1.2s`).
pub fn format_launch_meta(stage: PlaneLaunchStage, elapsed_secs: f32) -> String {
    format!(
        "{} · {}",
        launch_stage_label(stage),
        format_elapsed_secs(elapsed_secs)
    )
}

/// Compute elapsed seconds since `started_at_ms` given current epoch milliseconds.
pub fn elapsed_secs_since_ms(started_at_ms: u64, now_ms: u64) -> f32 {
    now_ms.saturating_sub(started_at_ms) as f32 / 1000.0
}

/// Return the normalized animation phase (`0.0..1.0`), strictly pinned to `0.0`
/// whenever `reduce_motion` is enabled.
#[inline]
pub fn launch_phase_normalized(phase_secs: f32, reduce_motion: bool) -> f32 {
    if reduce_motion || !phase_secs.is_finite() {
        return 0.0;
    }
    phase_secs.rem_euclid(LAUNCH_EMBLEM_PERIOD_SECS) / LAUNCH_EMBLEM_PERIOD_SECS
}

/// Linear RGBA interpolation (zero allocations, strictly theme-token derived).
#[inline]
fn mix_rgba(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

/// Smooth zero-overshoot cosine pulse in `0.0..=1.0`.
#[inline]
fn cosine_wave(phase01: f32) -> f32 {
    0.5 - 0.5 * (phase01 * TAU).cos()
}

/// Pure-GPUI per-agent startup emblem widget.
pub struct AgentLaunchEmblem;

impl AgentLaunchEmblem {
    /// Render the emblem sized to `size_px` x `size_px`.
    /// Callers pass `phase_secs` incremented by `FrameTickClock` strictly while
    /// launching and `!reduce_motion`; otherwise pass `0.0`.
    pub fn render(
        id_prefix: impl Into<SharedString>,
        plane_kind: PlaneKind,
        theme: StudioTheme,
        size_px: f32,
        phase_secs: f32,
        reduce_motion: bool,
    ) -> Div {
        let prefix: SharedString = id_prefix.into();
        let emblem_kind = LaunchEmblemKind::for_plane_kind(plane_kind);
        let phase01 = launch_phase_normalized(phase_secs, reduce_motion);

        let inner = div()
            .id(SharedString::from(format!("{prefix}-launch-emblem")))
            .w(px(size_px))
            .h(px(size_px))
            .flex_shrink_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _cx| {
                        paint_launch_emblem(bounds, emblem_kind, theme, size_px, phase01, window);
                    },
                )
                .size_full(),
            );
        div()
            .w(px(size_px))
            .h(px(size_px))
            .flex_shrink_0()
            .child(inner)
    }
}

fn paint_dot(center: Point<Pixels>, radius: f32, color: Rgba, window: &mut Window) {
    let d = radius * 2.0;
    let b = Bounds::new(
        point(center.x - px(radius), center.y - px(radius)),
        size(px(d), px(d)),
    );
    window.paint_quad(fill(b, color).corner_radii(gpui::Corners::all(px(radius))));
}

fn paint_segment_bar(
    a: Point<Pixels>,
    b: Point<Pixels>,
    half_width: f32,
    color: Rgba,
    window: &mut Window,
) {
    let dx = f32::from(b.x - a.x);
    let dy = f32::from(b.y - a.y);
    let len = (dx * dx + dy * dy).sqrt();
    if len <= 1e-4 {
        return;
    }
    let nx = (-dy / len) * half_width;
    let ny = (dx / len) * half_width;
    let mut pb = PathBuilder::fill();
    pb.move_to(point(a.x + px(nx), a.y + px(ny)));
    pb.line_to(point(b.x + px(nx), b.y + px(ny)));
    pb.line_to(point(b.x - px(nx), b.y - px(ny)));
    pb.line_to(point(a.x - px(nx), a.y - px(ny)));
    pb.close();
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

fn paint_launch_emblem(
    bounds: Bounds<Pixels>,
    kind: LaunchEmblemKind,
    theme: StudioTheme,
    size_px: f32,
    phase01: f32,
    window: &mut Window,
) {
    let cx = bounds.origin.x + bounds.size.width * 0.5;
    let cy = bounds.origin.y + bounds.size.height * 0.5;
    let s = size_px.max(8.0);
    let accent = if theme.variant.is_light() {
        mix_rgba(theme.pyrite, theme.surface_3, 0.25)
    } else {
        theme.pyrite
    };
    let ink_hi = theme.ink_primary;
    let ink_mid = theme.ink_secondary;
    let ink_lo = theme.ink_muted;

    match kind {
        LaunchEmblemKind::OrbitalLift => {
            // Subtle elliptical guide arc + 3 crisp nodes lifting into vertical alignment.
            let rx = s * 0.30;
            let ry = s * 0.36;
            let mut arc = PathBuilder::stroke(px((s * 0.055).max(0.9)));
            let arc_steps = 16usize;
            for i in 0..=arc_steps {
                let f = i as f32 / arc_steps as f32;
                let angle = -PI * 0.72 + f * (PI * 1.44);
                let p = point(cx + px(rx * angle.cos()), cy + px(ry * angle.sin()));
                if i == 0 {
                    arc.move_to(p);
                } else {
                    arc.line_to(p);
                }
            }
            if let Ok(path) = arc.build() {
                window.paint_path(path, theme.grid_major.alpha(0.65));
            }

            // Three nodes lift smoothly along the ellipse toward the vertical center axis.
            let lift = cosine_wave(phase01);
            for (idx, offset) in [(-0.26_f32, 0.0_f32), (0.0, 0.14), (0.26, 0.28)]
                .iter()
                .enumerate()
            {
                let local_wave = cosine_wave((phase01 + offset.1).rem_euclid(1.0));
                let align_x = (1.0 - lift) * (s * offset.0) * 0.72;
                let node_y = -(local_wave - 0.5) * s * 0.42 + offset.0 * s * 0.32;
                let radius = if idx == 0 { s * 0.115 } else { s * 0.095 };
                let color = match idx {
                    0 => accent,
                    1 => mix_rgba(ink_hi, accent, 0.25 * local_wave),
                    _ => ink_mid.alpha(0.75 + 0.25 * local_wave),
                };
                paint_dot(
                    point(cx + px(align_x), cy + px(node_y)),
                    radius,
                    color,
                    window,
                );
            }
        }
        LaunchEmblemKind::RadialSunburst => {
            // Crisp 8-ray geometric sunburst pulsing symmetrically with smooth cadence.
            let ray_count = 8usize;
            let wave = cosine_wave(phase01);
            let inner = s * (0.14 + 0.02 * wave);
            let stroke_hw = (s * 0.042).max(0.65);
            for i in 0..ray_count {
                let angle = (i as f32 / ray_count as f32) * TAU - FRAC_PI_2;
                let pulse =
                    cosine_wave((phase01 + (i as f32) / (ray_count as f32)).rem_euclid(1.0));
                let outer = s * (0.31 + 0.11 * pulse);
                let a = point(cx + px(inner * angle.cos()), cy + px(inner * angle.sin()));
                let b = point(cx + px(outer * angle.cos()), cy + px(outer * angle.sin()));
                let color = if pulse > 0.68 {
                    mix_rgba(ink_hi, accent, (pulse - 0.68) / 0.32)
                } else {
                    mix_rgba(ink_lo, ink_hi, pulse)
                };
                paint_segment_bar(a, b, stroke_hw, color, window);
            }
            paint_dot(point(cx, cy), s * 0.072, accent.alpha(0.9), window);
        }
        LaunchEmblemKind::PrecisionAperture => {
            // 6-segment mechanical shutter ring stepping smoothly around the center.
            let seg_count = 6usize;
            let r = s * 0.33;
            let stroke_w = px((s * 0.105).max(1.4));
            let active_float = phase01 * seg_count as f32;
            let step_angle = TAU / seg_count as f32;
            let gap = 0.22_f32;
            for i in 0..seg_count {
                let a0 = -FRAC_PI_2 + i as f32 * step_angle + gap * 0.5;
                let a1 = -FRAC_PI_2 + (i + 1) as f32 * step_angle - gap * 0.5;
                let mut pb = PathBuilder::stroke(stroke_w);
                let arc_steps = 6usize;
                for st in 0..=arc_steps {
                    let t = st as f32 / arc_steps as f32;
                    let ang = a0 + (a1 - a0) * t;
                    let p = point(cx + px(r * ang.cos()), cy + px(r * ang.sin()));
                    if st == 0 {
                        pb.move_to(p);
                    } else {
                        pb.line_to(p);
                    }
                }
                let dist = {
                    let d = (i as f32 - active_float).rem_euclid(seg_count as f32);
                    d.min(seg_count as f32 - d)
                };
                let emphasis = (1.0 - dist / 2.2).clamp(0.0, 1.0);
                let color = if emphasis > 0.55 {
                    mix_rgba(ink_hi, accent, (emphasis - 0.55) / 0.45)
                } else {
                    mix_rgba(theme.grid_major, ink_mid, emphasis / 0.55)
                };
                if let Ok(path) = pb.build() {
                    window.paint_path(path, color);
                }
            }
            paint_dot(point(cx, cy), s * 0.08, theme.ink_muted.alpha(0.6), window);
        }
        LaunchEmblemKind::FourPointFacet => {
            // Crisp 4-point diamond oscillating smoothly along cardinal axes.
            let wave = cosine_wave(phase01);
            let outer_r = s * (0.37 + 0.05 * wave);
            let waist_r = s * (0.115 - 0.025 * wave);
            let mut outer = PathBuilder::fill();
            let pts = [
                point(cx, cy - px(outer_r)),
                point(cx + px(waist_r), cy - px(waist_r)),
                point(cx + px(outer_r), cy),
                point(cx + px(waist_r), cy + px(waist_r)),
                point(cx, cy + px(outer_r)),
                point(cx - px(waist_r), cy + px(waist_r)),
                point(cx - px(outer_r), cy),
                point(cx - px(waist_r), cy - px(waist_r)),
            ];
            outer.move_to(pts[0]);
            for p in &pts[1..] {
                outer.line_to(*p);
            }
            outer.close();
            if let Ok(path) = outer.build() {
                window.paint_path(path, mix_rgba(ink_mid, ink_hi, wave).alpha(0.92));
            }

            // Inner cardinal Pyrite facet + subtle ticks.
            let inner_r = s * (0.17 + 0.04 * (1.0 - wave));
            let mut inner = PathBuilder::fill();
            inner.move_to(point(cx, cy - px(inner_r)));
            inner.line_to(point(cx + px(inner_r * 0.55), cy));
            inner.line_to(point(cx, cy + px(inner_r)));
            inner.line_to(point(cx - px(inner_r * 0.55), cy));
            inner.close();
            if let Ok(path) = inner.build() {
                window.paint_path(path, accent.alpha(0.85 + 0.15 * wave));
            }
        }
        LaunchEmblemKind::MineralPrism => {
            // Tight geometric hexagonal mineral prism harmonizing with `MonolithIndicator`.
            let wave = cosine_wave(phase01);
            let r = s * 0.37;
            let mut hex = PathBuilder::stroke(px((s * 0.07).max(1.0)));
            for i in 0..=6usize {
                let ang = -FRAC_PI_2 + (i % 6) as f32 * (TAU / 6.0);
                let p = point(cx + px(r * ang.cos()), cy + px(r * ang.sin()));
                if i == 0 {
                    hex.move_to(p);
                } else {
                    hex.line_to(p);
                }
            }
            if let Ok(path) = hex.build() {
                window.paint_path(path, theme.grid_major.alpha(0.95));
            }

            // Central Pyrite facet shearing subtly along the vertical cleavage seam.
            let shear = (wave - 0.5) * s * 0.09;
            let facet_r = s * (0.20 + 0.04 * wave);
            let mut facet = PathBuilder::fill();
            facet.move_to(point(cx + px(shear * 0.4), cy - px(facet_r)));
            facet.line_to(point(cx + px(facet_r * 0.72), cy));
            facet.line_to(point(cx - px(shear * 0.4), cy + px(facet_r)));
            facet.line_to(point(cx - px(facet_r * 0.72), cy));
            facet.close();
            if let Ok(path) = facet.build() {
                window.paint_path(path, accent.alpha(0.78 + 0.22 * wave));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skarn_protocol::{PlaneCapabilities, PlaneId};

    fn desc(kind: PlaneKind, name: &str) -> PlaneDescriptor {
        PlaneDescriptor {
            id: PlaneId::new("test_plane").unwrap(),
            kind,
            display_name: name.to_owned(),
            capabilities: PlaneCapabilities::default(),
            available: true,
        }
    }

    #[test]
    fn each_plane_kind_maps_to_distinct_emblem_and_claude_agent_branding() {
        assert_eq!(
            LaunchEmblemKind::for_plane_kind(PlaneKind::AntigravityAcp),
            LaunchEmblemKind::OrbitalLift
        );
        assert_eq!(
            LaunchEmblemKind::for_plane_kind(PlaneKind::ClaudeAgentCli),
            LaunchEmblemKind::RadialSunburst
        );
        assert_eq!(
            LaunchEmblemKind::for_plane_kind(PlaneKind::CodexAppServer),
            LaunchEmblemKind::PrecisionAperture
        );
        assert_eq!(
            LaunchEmblemKind::for_plane_kind(PlaneKind::GeminiCliAcp),
            LaunchEmblemKind::FourPointFacet
        );
        assert_eq!(
            LaunchEmblemKind::for_plane_kind(PlaneKind::NativeSkarn),
            LaunchEmblemKind::MineralPrism
        );
        assert_eq!(
            LaunchEmblemKind::for_plane_kind(PlaneKind::CustomAcp),
            LaunchEmblemKind::MineralPrism
        );

        let claude_title = launch_title(&desc(PlaneKind::ClaudeAgentCli, "Claude Code"));
        assert_eq!(claude_title, "Starting Claude Agent…");
        assert!(!claude_title.contains("Claude Code"));

        assert_eq!(
            launch_title(&desc(PlaneKind::AntigravityAcp, "Antigravity")),
            "Starting Antigravity…"
        );
        assert_eq!(
            launch_title(&desc(PlaneKind::CodexAppServer, "Codex")),
            "Starting Codex…"
        );
        assert_eq!(
            launch_title(&desc(PlaneKind::GeminiCliAcp, "Gemini CLI")),
            "Starting Gemini CLI…"
        );
        assert_eq!(
            launch_title(&desc(PlaneKind::NativeSkarn, "Native Skarn")),
            "Starting Skarn…"
        );
        assert_eq!(
            launch_title(&desc(PlaneKind::CustomAcp, "Local ACP")),
            "Starting Local ACP…"
        );
    }

    #[test]
    fn stage_labels_elapsed_formatting_and_reduce_motion_hold() {
        assert_eq!(launch_stage_label(PlaneLaunchStage::Spawning), "Spawning…");
        assert_eq!(
            launch_stage_label(PlaneLaunchStage::Initializing),
            "Initializing…"
        );
        assert_eq!(
            launch_stage_label(PlaneLaunchStage::OpeningSession),
            "Opening session…"
        );
        assert_eq!(
            launch_stage_label(PlaneLaunchStage::Connecting),
            "Connecting…"
        );
        assert_eq!(format_elapsed_secs(1.44), "1.4s");
        assert_eq!(format_elapsed_secs(-2.0), "0.0s");
        assert_eq!(
            format_launch_meta(PlaneLaunchStage::Initializing, 1.24),
            "Initializing… · 1.2s"
        );
        assert_eq!(elapsed_secs_since_ms(1_000, 2_450), 1.45);
        assert_eq!(elapsed_secs_since_ms(3_000, 2_000), 0.0);

        // `reduce_motion` strictly freezes phase at 0.0 regardless of elapsed time.
        assert_eq!(launch_phase_normalized(0.75, true), 0.0);
        assert_eq!(launch_phase_normalized(42.1, true), 0.0);
        assert!(launch_phase_normalized(0.4, false) > 0.0);
    }
}
