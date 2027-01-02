use gpui::{
    canvas, div, point, px, Bounds, ParentElement, PathBuilder, Pixels, Rgba, Styled, Window,
};

pub struct StartupIntro;

const CANVAS_SIZE: f32 = 360.0;
const LOGO_SCALE: f32 = 3.95;

impl StartupIntro {
    pub fn render(progress: f32, reduce_motion: bool) -> impl gpui::IntoElement {
        let p = if reduce_motion {
            1.0
        } else {
            progress.clamp(0.0, 1.0)
        };

        // 6.2-second cinematic sequence.
        let convergence = ease((p / 0.36).clamp(0.0, 1.0));
        let seam_draw = ease(((p - 0.36) / 0.20).clamp(0.0, 1.0));
        let ignition = ease(((p - 0.56) / 0.13).clamp(0.0, 1.0));
        let wordmark = ease(((p - 0.69) / 0.12).clamp(0.0, 1.0));
        let tagline = ease(((p - 0.80) / 0.12).clamp(0.0, 1.0));
        let fade = 1.0 - ease(((p - 0.96) / 0.04).clamp(0.0, 1.0));


        div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0x080A0DFF))
            .opacity(fade)
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _cx| {
                        paint_emblem(bounds, convergence, seam_draw, ignition, window);
                    },
                )
                .w(px(CANVAS_SIZE))
                .h(px(CANVAS_SIZE)),
            )
            .child(
                div()
                    .mt(px(0.0))
                    .text_color(gpui::rgb(0xE1E5EB))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_size(px(50.0))
                    .opacity(wordmark)
                    .child("S K A R N"),
            )
            .child(
                div()
                    .mt(px(22.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(14.0))
                    .opacity(tagline)
                    .child(div().w(px(42.0)).h(px(1.5)).bg(gpui::rgb(0xB88B45)))
                    .child(
                        div()
                            .text_color(gpui::rgb(0xE0BB79))
                            .text_size(px(14.0))
                            .font_weight(gpui::FontWeight::BOLD)
                            .child("PARALLEL AGENTS. ONE WORKSPACE. EVERY CHANGE IN SIGHT."),
                    )
                    .child(div().w(px(42.0)).h(px(1.5)).bg(gpui::rgb(0xB88B45))),
            )
            .child(
                div()
                    .mt(px(12.0))
                    .text_color(gpui::rgb(0x777F8B))
                    .text_size(px(11.0))
                    .opacity(tagline * 0.85)
                    .child("AI-POWERED DESKTOP CODING WORKSPACE"),
            )
    }
}

fn ease(v: f32) -> f32 {
    let x = v.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn paint_polygon(
    bounds: Bounds<Pixels>,
    points: &[(f32, f32)],
    offset_x: f32,
    offset_y: f32,
    color: Rgba,
    window: &mut Window,
) {
    let margin = (CANVAS_SIZE - 64.0 * LOGO_SCALE) / 2.0;
    let ox = bounds.origin.x + px(margin);
    let oy = bounds.origin.y + px(margin);

    let mut path = PathBuilder::fill();

    for (i, (x, y)) in points.iter().enumerate() {
        let p = point(
            ox + px(x * LOGO_SCALE + offset_x),
            oy + px(y * LOGO_SCALE + offset_y),
        );

        if i == 0 {
            path.move_to(p);
        } else {
            path.line_to(p);
        }
    }

    path.close();

    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn paint_partial_seam(
    bounds: Bounds<Pixels>,
    progress: f32,
    width: f32,
    color: Rgba,
    window: &mut Window,
) {
    let seam = [
        (32.0, 4.0),
        (32.0, 15.0),
        (25.0, 19.0),
        (25.0, 28.0),
        (39.0, 36.0),
        (39.0, 45.0),
        (32.0, 49.0),
        (32.0, 60.0),
    ];

    let margin = (CANVAS_SIZE - 64.0 * LOGO_SCALE) / 2.0;
    let ox = bounds.origin.x + px(margin);
    let oy = bounds.origin.y + px(margin);

    let total_segments = (seam.len() - 1) as f32;
    let travelled = progress.clamp(0.0, 1.0) * total_segments;
    let completed = travelled.floor() as usize;
    let partial = travelled - completed as f32;

    let mut path = PathBuilder::stroke(px(width));

    path.move_to(point(
        ox + px(seam[0].0 * LOGO_SCALE),
        oy + px(seam[0].1 * LOGO_SCALE),
    ));

    for i in 1..=completed.min(seam.len() - 1) {
        path.line_to(point(
            ox + px(seam[i].0 * LOGO_SCALE),
            oy + px(seam[i].1 * LOGO_SCALE),
        ));
    }

    if completed < seam.len() - 1 {
        let a = seam[completed];
        let b = seam[completed + 1];

        path.line_to(point(
            ox + px((a.0 + (b.0 - a.0) * partial) * LOGO_SCALE),
            oy + px((a.1 + (b.1 - a.1) * partial) * LOGO_SCALE),
        ));
    }

    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn paint_emblem(
    bounds: Bounds<Pixels>,
    convergence: f32,
    seam_draw: f32,
    ignition: f32,
    window: &mut Window,
) {
    let left = [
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

    let right = [
        (35.0, 5.75),
        (56.0, 18.0),
        (56.0, 46.0),
        (35.0, 58.25),
        (35.0, 50.74),
        (42.0, 46.74),
        (42.0, 34.26),
        (28.0, 26.26),
        (28.0, 20.74),
        (35.0, 16.74),
    ];

    let travel = 1.0 - convergence;
    let left_x = -185.0 * travel;
    let left_y = -105.0 * travel;
    let right_x = 185.0 * travel;
    let right_y = 105.0 * travel;

    // Layered extrusion creates dimensional depth.
    for depth in [5.0, 3.0] {
        paint_polygon(
            bounds,
            &left,
            left_x + depth,
            left_y + depth,
            gpui::rgba(0x252A32FF),
            window,
        );
        paint_polygon(
            bounds,
            &right,
            right_x + depth,
            right_y + depth,
            gpui::rgba(0x252A32FF),
            window,
        );
    }

    // Metallic face layers.
    paint_polygon(
        bounds,
        &left,
        left_x,
        left_y,
        gpui::rgba(0x8D96A5FF),
        window,
    );
    paint_polygon(
        bounds,
        &right,
        right_x,
        right_y,
        gpui::rgba(0xDDE2E9FF),
        window,
    );

    // Progressive golden seam with layered energy glow.
    if seam_draw > 0.0 {
        paint_partial_seam(
            bounds,
            seam_draw,
            14.0,
            gpui::rgba(0xA85C19FF).alpha(ignition * 0.38),
            window,
        );

        paint_partial_seam(
            bounds,
            seam_draw,
            8.0,
            gpui::rgba(0xEBA13FFF).alpha(ignition * 0.75),
            window,
        );

        paint_partial_seam(
            bounds,
            seam_draw,
            3.2,
            gpui::rgba(0xFFF0D0FF).alpha(ignition),
            window,
        );
    }
}
