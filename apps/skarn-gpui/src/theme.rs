//! Skarn Studio v3 — Basalt Dark Mineral Palette, Typography & Concentric Geometry.
//!
//! Direct typed mapping from `apps/skarn-desktop/frontend/src/styles/tokens.css`
//! and `palette.css` into GPUI color/radius/font tokens. Strictly matte surfaces,
//! 1px architectural hairlines, zero neon glows, and zero glass blur.

use std::borrow::Cow;
use std::sync::Arc;

use gpui::{rgb, rgba, App, FontFeatures, Rgba};

/// Embedded SIL OFL UI typeface (`Schibsted Grotesk`) and monospace typeface (`CommitMono`).
pub const FONT_UI: &str = "Schibsted Grotesk";
pub const FONT_MONO: &str = "CommitMono";

/// Concentric radius scale (`tokens.css` §4).
#[allow(dead_code)]
pub const RADIUS_0: f32 = 0.0;
pub const RADIUS_1: f32 = 2.0;
pub const RADIUS_2: f32 = 4.0;
pub const RADIUS_SM: f32 = 6.0;
pub const RADIUS_MD: f32 = 10.0;
#[allow(dead_code)]
pub const RADIUS_LG: f32 = 14.0;
pub const RADIUS_PILL: f32 = 999.0;

/// Chrome geometry constants (`tokens.css` §8 + Studio v3 Standalone Agents rail).
pub const TITLEBAR_HEIGHT_PX: f32 = 40.0;
pub const SIDEBAR_WIDTH_PX: f32 = 260.0;
pub const SIDEBAR_ACCENT_PX: f32 = 2.0;

/// Typed Basalt Dark theme token palette (`tokens.css` §1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StudioTheme {
    // 5-step physical ink & surface ladder
    pub well: Rgba,             // --ink-well (#0d0c0b)
    pub ground: Rgba,           // --ink-canvas (#131210)
    pub faint: Rgba,            // --ink-faint (#161512)
    pub surface: Rgba,          // --ink-low (#191815)
    pub elevated: Rgba,         // --ink-mid (#211f1c)
    pub surface_3: Rgba,        // --surface-3 (#2a2723)
    pub surface_floating: Rgba, // --surface-floating (#24221f)
    pub surface_hover: Rgba,    // --surface-hover (#2e2b26)
    pub surface_active: Rgba,   // --surface-active (#36322d)

    // Architectural 1px gridlines & hairlines
    pub grid_major: Rgba,      // --grid-major (#36322d)
    pub grid_minor: Rgba,      // --grid-minor (#262320)
    pub grid_intersect: Rgba,  // --grid-intersect (#4a453e)
    pub hairline_subtle: Rgba, // --hairline-subtle
    pub hairline_faint: Rgba,  // --hairline-faint
    pub hairline_active: Rgba, // --hairline-active

    // Foreground ink ladder (WCAG 2.1 AA+ on Basalt surfaces)
    pub ink_bright: Rgba,    // --fg-bright (#f0ede6)
    pub ink_primary: Rgba,   // --fg-default (#ddd8ce)
    pub ink_secondary: Rgba, // --fg-muted (#a49e93)
    pub ink_muted: Rgba,     // --fg-faint (#8f897e)
    pub ink_disabled: Rgba,  // --fg-disabled (#666057)

    // Brand accent (Pyrite Ochre) & semantic truth
    pub pyrite: Rgba,             // --accent (#d99b52)
    pub pyrite_ink: Rgba,         // --accent-ink (#0d0c0b)
    pub ok: Rgba,                 // --ok (#4ebf8b)
    pub warn: Rgba,               // --warn (#e0a64b)
    pub err: Rgba,                // --err (#e06c65)
    pub info: Rgba,               // --info (#6fa6d9)
    pub ok_well: Rgba,            // --ok-well (#15261e)
    pub warn_well: Rgba,          // --warn-well (#282013)
    pub err_well: Rgba,           // --err-well (#2b1716)
    pub info_well: Rgba,          // --info-well (#16212c)
    pub tint_accent: Rgba,        // --tint-accent (rgba(217,155,82,0.14))
    pub tint_accent_strong: Rgba, // --tint-accent-strong (rgba(217,155,82,0.24))
    pub tint_ok: Rgba,            // --tint-ok
    pub tint_warn: Rgba,          // --tint-warn
    pub tint_err: Rgba,           // --tint-err
    pub tint_info: Rgba,          // --tint-info
}

impl StudioTheme {
    /// Canonical Studio v3 Basalt Dark palette.
    pub fn basalt_dark() -> Self {
        Self {
            well: rgb(0x0d0c0b),
            ground: rgb(0x131210),
            faint: rgb(0x161512),
            surface: rgb(0x191815),
            elevated: rgb(0x211f1c),
            surface_3: rgb(0x2a2723),
            surface_floating: rgb(0x24221f),
            surface_hover: rgb(0x2e2b26),
            surface_active: rgb(0x36322d),

            grid_major: rgb(0x36322d),
            grid_minor: rgb(0x262320),
            grid_intersect: rgb(0x4a453e),
            hairline_subtle: rgba(0xf0ede60f),
            hairline_faint: rgba(0xf0ede617),
            hairline_active: rgba(0xf0ede62e),

            ink_bright: rgb(0xf0ede6),
            ink_primary: rgb(0xddd8ce),
            ink_secondary: rgb(0xa49e93),
            ink_muted: rgb(0x8f897e),
            ink_disabled: rgb(0x666057),

            pyrite: rgb(0xd99b52),
            pyrite_ink: rgb(0x0d0c0b),
            ok: rgb(0x4ebf8b),
            warn: rgb(0xe0a64b),
            err: rgb(0xe06c65),
            info: rgb(0x6fa6d9),
            ok_well: rgb(0x15261e),
            warn_well: rgb(0x282013),
            err_well: rgb(0x2b1716),
            info_well: rgb(0x16212c),
            tint_accent: rgba(0xd99b5224),
            tint_accent_strong: rgba(0xd99b523d),
            tint_ok: rgba(0x4ebf8b24),
            tint_warn: rgba(0xe0a64b24),
            tint_err: rgba(0xe06c6524),
            tint_info: rgba(0x6fa6d924),
        }
    }
}

impl Default for StudioTheme {
    fn default() -> Self {
        Self::basalt_dark()
    }
}

/// Enable OpenType tabular numerals (`tnum`) for metrics, timestamps, and percentages.
pub fn tabular_nums() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".to_string(), 1)]))
}

/// Embedded Studio v3 fonts (`Schibsted Grotesk` + `CommitMono`) loaded directly from repo assets.
pub fn embedded_font_bytes() -> Vec<Cow<'static, [u8]>> {
    vec![
        Cow::Borrowed(include_bytes!(
            "../../skarn-desktop/frontend/src/assets/fonts/SchibstedGrotesk-Regular.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../../skarn-desktop/frontend/src/assets/fonts/SchibstedGrotesk-Italic.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../../skarn-desktop/frontend/src/assets/fonts/SchibstedGrotesk-Medium.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../../skarn-desktop/frontend/src/assets/fonts/SchibstedGrotesk-MediumItalic.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../../skarn-desktop/frontend/src/assets/fonts/SchibstedGrotesk-SemiBold.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../../skarn-desktop/frontend/src/assets/fonts/SchibstedGrotesk-SemiBoldItalic.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../../skarn-desktop/frontend/src/assets/fonts/CommitMono-400-Regular.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../../skarn-desktop/frontend/src/assets/fonts/CommitMono-400-Italic.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../../skarn-desktop/frontend/src/assets/fonts/CommitMono-450-Regular.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../../skarn-desktop/frontend/src/assets/fonts/CommitMono-450-Italic.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../../skarn-desktop/frontend/src/assets/fonts/CommitMono-700-Regular.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../../skarn-desktop/frontend/src/assets/fonts/CommitMono-700-Italic.ttf"
        )),
    ]
}

/// Register bundled `Schibsted Grotesk` and `CommitMono` fonts in GPUI's DirectWrite/platform text system.
pub fn register_studio_fonts(cx: &App) -> gpui::Result<()> {
    cx.text_system().add_fonts(embedded_font_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basalt_dark_matches_tokens_css_hex_values() {
        let t = StudioTheme::basalt_dark();
        assert_eq!(u32::from(t.well), 0x0d0c0bff);
        assert_eq!(u32::from(t.ground), 0x131210ff);
        assert_eq!(u32::from(t.surface), 0x191815ff);
        assert_eq!(u32::from(t.elevated), 0x211f1cff);
        assert_eq!(u32::from(t.grid_major), 0x36322dff);
        assert_eq!(u32::from(t.grid_minor), 0x262320ff);
        assert_eq!(u32::from(t.ink_primary), 0xddd8ceff);
        assert_eq!(u32::from(t.ink_secondary), 0xa49e93ff);
        assert_eq!(u32::from(t.ink_muted), 0x8f897eff);
        assert_eq!(u32::from(t.pyrite), 0xd99b52ff);
        assert_eq!(u32::from(t.err), 0xe06c65ff);
        assert_eq!(u32::from(t.ok), 0x4ebf8bff);
    }

    #[test]
    fn studio_fonts_are_embedded_and_non_empty() {
        let fonts = embedded_font_bytes();
        assert_eq!(fonts.len(), 12);
        assert!(fonts.iter().all(|bytes| !bytes.is_empty()));
    }

    #[test]
    fn chrome_and_radius_invariants_match_constitution() {
        assert_eq!(TITLEBAR_HEIGHT_PX, 40.0);
        assert_eq!(SIDEBAR_WIDTH_PX, 260.0);
        assert_eq!(SIDEBAR_ACCENT_PX, 2.0);
        assert_eq!(RADIUS_0, 0.0);
        assert_eq!(RADIUS_1, 2.0);
        assert_eq!(RADIUS_2, 4.0);
        assert_eq!(FONT_UI, "Schibsted Grotesk");
        assert_eq!(FONT_MONO, "CommitMono");
    }
}
