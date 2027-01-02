//! Pure-GPUI vector Cleavage Shear monolith thinking indicator.

use std::time::Duration;

use gpui::{
    canvas, div, point, prelude::*, px, Animation, AnimationExt, Bounds, Div, LineCap, LineJoin,
    PathBuilder, PathStyle, Pixels, Point, Rgba, SharedString, Stateful, StrokeOptions, Window,
};

use crate::theme::{light_accent, mix_rgba, StudioTheme, ThemeVariant};

// ---------------------------------------------------------------------------
// MonolithIndicator — pure-GPUI vector Cleavage Shear thinking indicator
// ---------------------------------------------------------------------------

/// Visual lifecycle state for [`MonolithIndicator`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MonolithState {
    /// Active Cleavage Shear cycle (~1.8s loop; static closed hex under `reduce_motion`).
    Working,
    #[cfg(test)]
    /// Locked closed hexagon with muted amber seam (zero motion).
    Paused,
    #[cfg(test)]
    /// Locked closed hexagon with muted amber seam (zero motion).
    Stopped,
    #[cfg(test)]
    /// Locked closed hexagon with muted amber seam (zero motion).
    Failed,
}

/// 64×64 master coordinate system matching `assets/brand/skarn-mark.svg`.
const MONOLITH_GRID: f32 = 64.0;
const MONOLITH_CYCLE_MS: u64 = 1800;

const MONOLITH_LEFT_HALF: [(f32, f32); 10] = [
    (29.0, 5.75),
    (8.0, 18.0),
    (8.0, 46.0),
    (29.0, 58.25),
    (29.0, 47.26),
    (36.0, 43.26),
    (36.0, 37.74),
    (22.0, 29.74),
    (22.0, 17.26),
    (29.0, 13.26),
];

const MONOLITH_LEFT_WALL: [(f32, f32); 4] =
    [(8.0, 18.0), (17.0, 23.25), (17.0, 40.75), (8.0, 46.0)];

const MONOLITH_LEFT_BOT_BEVEL: [(f32, f32); 4] =
    [(8.0, 46.0), (17.0, 40.75), (29.0, 47.75), (29.0, 58.25)];

const MONOLITH_RIGHT_HALF: [(f32, f32); 10] = [
    (35.0, 58.25),
    (56.0, 46.0),
    (56.0, 18.0),
    (35.0, 5.75),
    (35.0, 16.74),
    (28.0, 20.74),
    (28.0, 26.26),
    (42.0, 34.26),
    (42.0, 46.74),
    (35.0, 50.74),
];

const MONOLITH_RIGHT_WALL: [(f32, f32); 4] =
    [(56.0, 46.0), (47.0, 40.75), (47.0, 23.25), (56.0, 18.0)];

const MONOLITH_SPINE: [(f32, f32); 8] = [
    (32.0, 4.0),
    (32.0, 15.0),
    (25.0, 19.0),
    (25.0, 28.0),
    (39.0, 36.0),
    (39.0, 45.0),
    (32.0, 49.0),
    (32.0, 60.0),
];

const MONOLITH_PYRITE_VEIN: [(f32, f32); 14] = [
    (32.0, 5.0),
    (30.55, 14.16),
    (23.55, 18.16),
    (23.55, 28.84),
    (37.55, 36.84),
    (37.55, 44.16),
    (30.55, 48.16),
    (32.0, 59.0),
    (33.45, 49.84),
    (40.45, 45.84),
    (40.45, 35.16),
    (26.45, 27.16),
    (26.45, 19.84),
    (33.45, 15.84),
];

#[derive(Clone, Copy, Debug)]
pub(super) struct MonolithPalette {
    left_face: Rgba,
    left_wall: Rgba,
    left_bot_bevel: Rgba,
    right_face: Rgba,
    right_wall: Rgba,
    pub(super) right_hairline: Option<Rgba>,
    pub(super) channel_core: Rgba,
    pub(super) seam_rest: Rgba,
    pub(super) seam_peak: Rgba,
}

pub(super) fn monolith_palette(theme: StudioTheme, state: MonolithState) -> MonolithPalette {
    let highlight = if theme.variant.is_light() {
        theme.surface_3
    } else {
        theme.ink_bright
    };
    let (seam_rest, seam_peak) = match state {
        MonolithState::Working => {
            let base = light_accent(theme);
            let rest = base.alpha(0.84);
            let peak = mix_rgba(base, highlight, 0.24).alpha(1.0);
            (rest, peak)
        }
        #[cfg(test)]
        MonolithState::Paused | MonolithState::Stopped | MonolithState::Failed => {
            let base = if theme.variant.is_light() {
                mix_rgba(theme.warn, theme.surface_3, 0.22)
            } else {
                theme.warn
            };
            let muted = base.alpha(0.55);
            (muted, muted)
        }
    };

    match theme.variant {
        ThemeVariant::AlabasterDaylight => MonolithPalette {
            left_face: theme.ink_secondary,
            left_wall: theme.ink_primary,
            left_bot_bevel: theme.ink_bright,
            right_face: theme.surface_3,
            right_wall: theme.well,
            right_hairline: Some(theme.ink_muted.alpha(0.55)),
            channel_core: theme.ink_bright,
            seam_rest,
            seam_peak,
        },
        ThemeVariant::BasaltDark | ThemeVariant::CordieriteGalaxy => MonolithPalette {
            left_face: theme.grid_major,
            left_wall: theme.grid_minor,
            left_bot_bevel: theme.surface,
            right_face: theme.ink_bright,
            right_wall: theme.ink_primary,
            right_hairline: None,
            channel_core: theme.well,
            seam_rest,
            seam_peak,
        },
    }
}

/// Cleavage Shear cadence in `[0.0, 1.0]` for normalized cycle phase `delta`:
/// - `0.00..0.28`: ease-out shear open (`0 -> 1`)
/// - `0.28..0.45`: crisp mechanical hold (`1`)
/// - `0.45..0.72`: weighted ease-in-out snap shut (`1 -> 0`)
/// - `0.72..1.00`: grounded rest (`0`)
pub(super) fn cleavage_shear_factor(delta: f32) -> f32 {
    let d = delta.rem_euclid(1.0);
    if d < 0.28 {
        let u = d / 0.28;
        1.0 - (1.0 - u).powi(3)
    } else if d < 0.45 {
        1.0
    } else if d < 0.72 {
        let u = (d - 0.45) / 0.27;
        let ease = if u < 0.5 {
            4.0 * u * u * u
        } else {
            1.0 - (-2.0 * u + 2.0).powi(3) / 2.0
        };
        1.0 - ease
    } else {
        0.0
    }
}

/// Proportional horizontal travel in logical pixels:
/// `0.8px` at `16px` (inline header/sidebar), `1.5px` at `24–28px` (waiting state).
pub(super) fn shear_travel_px(size_px: f32) -> f32 {
    if size_px <= 16.0 {
        0.8
    } else if size_px >= 24.0 {
        1.5
    } else {
        let t = (size_px - 16.0) / 8.0;
        0.8 + t * 0.7
    }
}

fn fill_polygon_shifted(
    window: &mut Window,
    pts: &[(f32, f32)],
    origin: Point<Pixels>,
    scale: f32,
    dx_px: f32,
    color: Rgba,
) {
    let mut builder = PathBuilder::fill();
    let scaled: Vec<Point<Pixels>> = pts
        .iter()
        .map(|(x, y)| point(origin.x + px(x * scale + dx_px), origin.y + px(y * scale)))
        .collect();
    builder.add_polygon(&scaled, true);
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn stroke_polygon_shifted(
    window: &mut Window,
    pts: &[(f32, f32)],
    origin: Point<Pixels>,
    scale: f32,
    dx_px: f32,
    width_px: f32,
    color: Rgba,
) {
    let mut builder =
        PathBuilder::stroke(px(width_px)).with_style(PathStyle::Stroke(StrokeOptions {
            line_width: width_px,
            line_cap: LineCap::Butt,
            line_join: LineJoin::Miter,
            miter_limit: 4.0,
        }));
    let scaled: Vec<Point<Pixels>> = pts
        .iter()
        .map(|(x, y)| point(origin.x + px(x * scale + dx_px), origin.y + px(y * scale)))
        .collect();
    builder.add_polygon(&scaled, true);
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn stroke_polyline(
    window: &mut Window,
    pts: &[(f32, f32)],
    origin: Point<Pixels>,
    scale: f32,
    width_px: f32,
    color: Rgba,
) {
    if pts.len() < 2 {
        return;
    }
    let mut builder =
        PathBuilder::stroke(px(width_px)).with_style(PathStyle::Stroke(StrokeOptions {
            line_width: width_px,
            line_cap: LineCap::Butt,
            line_join: LineJoin::Miter,
            miter_limit: 4.0,
        }));
    builder.move_to(point(
        origin.x + px(pts[0].0 * scale),
        origin.y + px(pts[0].1 * scale),
    ));
    for (x, y) in &pts[1..] {
        builder.line_to(point(origin.x + px(x * scale), origin.y + px(y * scale)));
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn paint_monolith(
    bounds: Bounds<Pixels>,
    theme: StudioTheme,
    size_px: f32,
    state: MonolithState,
    shear_factor: f32,
    window: &mut Window,
) {
    let draw_size = size_px
        .min(f32::from(bounds.size.width))
        .min(f32::from(bounds.size.height))
        .max(1.0);
    let scale = draw_size / MONOLITH_GRID;
    let origin = point(
        bounds.origin.x + (bounds.size.width - px(draw_size)) * 0.5,
        bounds.origin.y + (bounds.size.height - px(draw_size)) * 0.5,
    );

    let palette = monolith_palette(theme, state);
    let clamped_factor = if matches!(state, MonolithState::Working) {
        shear_factor.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let max_offset = shear_travel_px(draw_size).min(draw_size * 0.12);
    let offset = max_offset * clamped_factor;
    let detailed = draw_size >= 20.0;

    // 1. Anchored dark cleavage channel core strictly underneath the shearing seam.
    let channel_width = (6.0 * scale + 2.0 * offset).max(1.0);
    stroke_polyline(
        window,
        &MONOLITH_SPINE,
        origin,
        scale,
        channel_width,
        palette.channel_core,
    );

    // 2. Left basalt half shifting -offset along X.
    fill_polygon_shifted(
        window,
        &MONOLITH_LEFT_HALF,
        origin,
        scale,
        -offset,
        palette.left_face,
    );
    if detailed {
        fill_polygon_shifted(
            window,
            &MONOLITH_LEFT_WALL,
            origin,
            scale,
            -offset,
            palette.left_wall,
        );
        fill_polygon_shifted(
            window,
            &MONOLITH_LEFT_BOT_BEVEL,
            origin,
            scale,
            -offset,
            palette.left_bot_bevel,
        );
    }

    // 3. Right alabaster half shifting +offset along X.
    fill_polygon_shifted(
        window,
        &MONOLITH_RIGHT_HALF,
        origin,
        scale,
        offset,
        palette.right_face,
    );
    if detailed {
        fill_polygon_shifted(
            window,
            &MONOLITH_RIGHT_WALL,
            origin,
            scale,
            offset,
            palette.right_wall,
        );
    }
    if let Some(hairline) = palette.right_hairline {
        stroke_polygon_shifted(
            window,
            &MONOLITH_RIGHT_HALF,
            origin,
            scale,
            offset,
            1.0,
            hairline,
        );
    }

    // 4. Anchored pyrite S-vein with subtle luminance/opacity lift at peak shear.
    let seam_color = mix_rgba(palette.seam_rest, palette.seam_peak, clamped_factor);
    if detailed {
        fill_polygon_shifted(
            window,
            &MONOLITH_PYRITE_VEIN,
            origin,
            scale,
            0.0,
            seam_color,
        );
    } else {
        stroke_polyline(
            window,
            &MONOLITH_SPINE,
            origin,
            scale,
            (4.0 * scale).max(1.0),
            seam_color,
        );
    }
}

/// Pure-GPUI vector Split Hexagonal Mineral Monolith indicator (`PathBuilder` +
/// `AnimationExt::with_animation`). Zero raster assets, zero Rust timers, and
/// zero animation ticks under `App::reduce_motion` or non-`Working` states.
pub struct MonolithIndicator;

impl MonolithIndicator {
    /// Returns `true` strictly when the indicator should schedule continuous animation ticks.
    #[inline]
    pub const fn is_animating(state: MonolithState, reduce_motion: bool) -> bool {
        matches!(state, MonolithState::Working) && !reduce_motion
    }

    pub fn render(
        id_prefix: impl Into<SharedString>,
        theme: StudioTheme,
        size_px: f32,
        state: MonolithState,
        reduce_motion: bool,
    ) -> Stateful<Div> {
        let prefix: SharedString = id_prefix.into();
        let outer_id = SharedString::from(format!("{prefix}-monolith"));
        let anim_id = SharedString::from(format!("{prefix}-monolith-shear"));

        let container = div()
            .id(outer_id)
            .w(px(size_px))
            .h(px(size_px))
            .flex_shrink_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center();

        if Self::is_animating(state, reduce_motion) {
            let inner = div().size_full().with_animation(
                anim_id,
                Animation::new(Duration::from_millis(MONOLITH_CYCLE_MS)).repeat_synced(),
                move |el, delta| {
                    let factor = cleavage_shear_factor(delta);
                    el.child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _cx| {
                                paint_monolith(bounds, theme, size_px, state, factor, window);
                            },
                        )
                        .size_full(),
                    )
                },
            );
            container.child(inner)
        } else {
            container.child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _cx| {
                        paint_monolith(bounds, theme, size_px, state, 0.0, window);
                    },
                )
                .size_full(),
            )
        }
    }
}
