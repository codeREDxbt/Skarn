//! Skarn Studio v3 — Multi-Theme Mineral Palettes, Typography & Concentric Geometry.
//!
//! Direct typed mapping from Skarn Studio v3 design tokens (mineral dark,
//! light, and galaxy themes) into GPUI color/radius/font tokens. Strictly
//! matte surfaces, 1px architectural hairlines, zero neon glows, and zero glass blur.

use std::borrow::Cow;
use std::sync::Arc;

use gpui::{div, px, rgb, rgba, App, Div, FontFeatures, Pixels, Rgba, Styled};

/// Embedded SIL OFL UI typeface (`Schibsted Grotesk`) and monospace typeface (`CommitMono`).
pub const FONT_UI: &str = "Schibsted Grotesk";
pub const FONT_MONO: &str = "CommitMono";

/// 4px spacing & geometry ladder (micro-gap `SPACE_HALF = 2.0` reserved for hairlines/tight chips).
#[allow(dead_code)]
pub const SPACE_HALF: f32 = 2.0;
pub const SPACE_1: f32 = 4.0;
pub const SPACE_2: f32 = 8.0;
pub const SPACE_3: f32 = 12.0;
pub const SPACE_4: f32 = 16.0;
pub const SPACE_5: f32 = 20.0;
pub const SPACE_6: f32 = 24.0;

/// Control & chrome height ladder.
pub const CONTROL_H_XS: f32 = 22.0;
pub const CONTROL_H_SM: f32 = 26.0;
pub const CONTROL_H_MD: f32 = 28.0;
pub const CONTROL_H_LG: f32 = 32.0;
pub const DRAWER_HEADER_H: f32 = 30.0;
pub const PANE_HEADER_H: f32 = 34.0;

/// T1 6-step typography scale (strict `>= 10.0` floor).
pub const TYPE_BADGE: f32 = 10.0;
pub const TYPE_META: f32 = 11.0;
pub const TYPE_UI: f32 = 12.0;
pub const TYPE_COMPACT: f32 = 13.0;
pub const TYPE_BODY: f32 = 14.0;
pub const TYPE_HEADING: f32 = 16.0;

/// T2 line-height multipliers paired with `TYPE_*`.
pub const LH_TIGHT: f32 = 1.3;
pub const LH_UI: f32 = 1.4;
pub const LH_PROSE: f32 = 1.6;

/// Compute a whole-pixel line height from a `TYPE_*` font size and `LH_*` multiplier.
#[inline]
pub fn lh_px(size_px: f32, factor: f32) -> Pixels {
    px((size_px * factor).round())
}

#[inline]
pub fn lh_tight(size_px: f32) -> Pixels {
    lh_px(size_px, LH_TIGHT)
}

#[inline]
pub fn lh_ui(size_px: f32) -> Pixels {
    lh_px(size_px, LH_UI)
}

#[inline]
pub fn lh_prose(size_px: f32) -> Pixels {
    lh_px(size_px, LH_PROSE)
}

/// Concentric radius scale (Craft Constitution v2, T3 Option B).
#[allow(dead_code)]
pub const RADIUS_0: f32 = 0.0;
pub const RADIUS_1: f32 = 2.0;
pub const RADIUS_2: f32 = 4.0;
pub const RADIUS_SM: f32 = 6.0;
pub const RADIUS_MD: f32 = 10.0;
pub const RADIUS_LG: f32 = 14.0;
pub const RADIUS_PILL: f32 = 999.0;

/// Compute a concentric inner corner radius (`outer - pad`), snapped cleanly
/// to Skarn's radius tiers with a floor of `RADIUS_1`.
#[inline]
pub const fn concentric_radius(outer: f32, pad: f32) -> f32 {
    let raw = outer - pad;
    if raw >= 12.0 {
        RADIUS_LG
    } else if raw >= 8.0 {
        RADIUS_MD
    } else if raw >= 5.0 {
        RADIUS_SM
    } else if raw >= 3.0 {
        RADIUS_2
    } else {
        RADIUS_1
    }
}

/// Chrome geometry constants (`tokens.css` §8 + Studio v3 Standalone Agents rail).
pub const TITLEBAR_HEIGHT_PX: f32 = 40.0;
pub const SIDEBAR_WIDTH_PX: f32 = 260.0;
pub const EDITOR_SIDEBAR_WIDTH_PX: f32 = 240.0;
pub const EDITOR_AGENT_DOCK_WIDTH_PX: f32 = 380.0;
pub const SIDEBAR_ACCENT_PX: f32 = 2.0;

/// Supported Studio v3 calibrated mineral themes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ThemeVariant {
    #[default]
    BasaltDark,
    AlabasterDaylight,
    CordieriteGalaxy,
}

impl ThemeVariant {
    pub const ALL: [Self; 3] = [
        Self::BasaltDark,
        Self::AlabasterDaylight,
        Self::CordieriteGalaxy,
    ];

    /// Canonical `settings.json` `ui.theme` string value.
    pub const fn settings_key(self) -> &'static str {
        match self {
            Self::BasaltDark => "skarn-dark",
            Self::AlabasterDaylight => "light",
            Self::CordieriteGalaxy => "galaxy",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::BasaltDark => "Basalt Dark",
            Self::AlabasterDaylight => "Alabaster Daylight",
            Self::CordieriteGalaxy => "Cordierite Galaxy",
        }
    }

    pub const fn subtitle(self) -> &'static str {
        match self {
            Self::BasaltDark => "Warm volcanic hornfels",
            Self::AlabasterDaylight => "Honed architectural limestone",
            Self::CordieriteGalaxy => "Deep cordierite indigo",
        }
    }

    pub const fn is_light(self) -> bool {
        matches!(self, Self::AlabasterDaylight)
    }

    /// Map persisted `settings.json` `ui.theme` strings (including legacy aliases).
    pub fn from_settings_key(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "light" | "alabaster" => Self::AlabasterDaylight,
            "galaxy" | "cordierite" => Self::CordieriteGalaxy,
            _ => Self::BasaltDark,
        }
    }

    pub fn palette(self) -> StudioTheme {
        match self {
            Self::BasaltDark => StudioTheme::basalt_dark(),
            Self::AlabasterDaylight => StudioTheme::alabaster_daylight(),
            Self::CordieriteGalaxy => StudioTheme::cordierite_galaxy(),
        }
    }
}

/// Typed Studio v3 mineral theme token palette.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StudioTheme {
    pub variant: ThemeVariant,

    // 5-step physical ink & surface ladder
    pub well: Rgba,             // --ink-well
    pub ground: Rgba,           // --ink-canvas
    pub faint: Rgba,            // --ink-faint
    pub surface: Rgba,          // --ink-low
    pub elevated: Rgba,         // --ink-mid
    pub surface_3: Rgba,        // --surface-3
    pub surface_floating: Rgba, // --surface-floating
    pub surface_hover: Rgba,    // --surface-hover
    pub surface_active: Rgba,   // --surface-active

    // Architectural 1px gridlines & hairlines
    pub grid_major: Rgba,      // --grid-major
    pub grid_minor: Rgba,      // --grid-minor
    pub grid_intersect: Rgba,  // --grid-intersect
    pub hairline_subtle: Rgba, // --hairline-subtle
    pub hairline_faint: Rgba,  // --hairline-faint
    pub hairline_active: Rgba, // --hairline-active

    // Foreground ink ladder (WCAG 2.1 AA+)
    pub ink_bright: Rgba,    // --fg-bright
    pub ink_primary: Rgba,   // --fg-default
    pub ink_secondary: Rgba, // --fg-muted
    pub ink_muted: Rgba,     // --fg-faint
    pub ink_disabled: Rgba,  // --fg-disabled

    // Semantic prose & inline code readability tokens (WCAG 2.1 AA verified)
    pub prose_ink: Rgba,
    pub prose_strong: Rgba,
    pub prose_muted: Rgba,
    pub code_inline_ink: Rgba,
    pub code_inline_bg: Rgba,
    pub code_inline_border: Rgba,
    pub code_block_bg: Rgba,
    pub syntax_keyword: Rgba,
    pub syntax_string: Rgba,
    pub syntax_type: Rgba,
    pub syntax_fn: Rgba,
    pub syntax_number: Rgba,
    pub syntax_comment: Rgba,
    pub syntax_punctuation: Rgba,

    // Brand accent & semantic truth
    pub pyrite: Rgba,             // --accent
    pub pyrite_ink: Rgba,         // --accent-ink
    pub ok: Rgba,                 // --ok
    pub warn: Rgba,               // --warn
    pub err: Rgba,                // --err
    pub info: Rgba,               // --info
    pub ok_well: Rgba,            // --ok-well
    pub warn_well: Rgba,          // --warn-well
    pub err_well: Rgba,           // --err-well
    pub info_well: Rgba,          // --info-well
    pub tint_accent: Rgba,        // --tint-accent
    pub tint_accent_strong: Rgba, // --tint-accent-strong
    pub tint_ok: Rgba,            // --tint-ok
    pub tint_warn: Rgba,          // --tint-warn
    pub tint_err: Rgba,           // --tint-err
    pub tint_info: Rgba,          // --tint-info

    // Backdrop scrim (single sanctioned overlay dim)
    pub scrim: Rgba, // --scrim

    // Syntax palette for fenced code blocks & native code editor
    pub syn_default: Rgba,
    pub syn_keyword: Rgba,
    pub syn_fn: Rgba,
    pub syn_type: Rgba,
    pub syn_string: Rgba,
    pub syn_number: Rgba,
    pub syn_comment: Rgba,
    pub syn_punct: Rgba,
    pub syn_attr: Rgba,

    // Code editor & unified diff mineral tokens (matte, zero neon)
    pub editor_active_line: Rgba,
    pub editor_gutter_ink: Rgba,
    pub editor_gutter_active: Rgba,
    pub editor_selection: Rgba,
    pub diff_add_bg: Rgba,
    pub diff_add_gutter: Rgba,
    pub diff_rem_bg: Rgba,
    pub diff_rem_gutter: Rgba,
    pub diff_hunk_bg: Rgba,
    pub diff_hunk_ink: Rgba,
}

impl StudioTheme {
    /// Canonical Studio v3 Basalt Dark palette (`tokens.css`).
    pub fn basalt_dark() -> Self {
        Self {
            variant: ThemeVariant::BasaltDark,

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
            ink_muted: rgb(0xa09a90),
            ink_disabled: rgb(0x666057),

            prose_ink: rgb(0xd8d3c9),
            prose_strong: rgb(0xf2efe9),
            prose_muted: rgb(0xa49e93),
            code_inline_ink: rgb(0x9cc2e8),
            code_inline_bg: rgb(0x1e242b),
            code_inline_border: rgb(0x2e3a47),
            code_block_bg: rgb(0x11100e),
            syntax_keyword: rgb(0xe5a95c),
            syntax_string: rgb(0x88cca5),
            syntax_type: rgb(0x9cc2e8),
            syntax_fn: rgb(0xf0ede6),
            syntax_number: rgb(0xe3b46f),
            syntax_comment: rgb(0x9a9489),
            syntax_punctuation: rgb(0xaba497),

            pyrite: rgb(0xd99b52),
            pyrite_ink: rgb(0x0d0c0b),
            ok: rgb(0x4ebf8b),
            warn: rgb(0xe0a64b),
            err: rgb(0xe47e77),
            info: rgb(0x6fa6d9),
            ok_well: rgb(0x15261e),
            warn_well: rgb(0x282013),
            err_well: rgb(0x2b1716),
            info_well: rgb(0x16212c),
            tint_accent: rgba(0xd99b5224),
            tint_accent_strong: rgba(0xd99b523d),
            tint_ok: rgba(0x4ebf8b24),
            tint_warn: rgba(0xe0a64b24),
            tint_err: rgba(0xe47e7724),
            tint_info: rgba(0x6fa6d924),

            scrim: rgba(0x0d0c0ba3),

            syn_default: rgb(0xddd8ce),
            syn_keyword: rgb(0xd99b52),
            syn_fn: rgb(0xf0ede6),
            syn_type: rgb(0xb8c7d9),
            syn_string: rgb(0x82c9a2),
            syn_number: rgb(0xe0a64b),
            syn_comment: rgb(0xa09a90),
            syn_punct: rgb(0xa49e93),
            syn_attr: rgb(0xc7b9a5),

            editor_active_line: rgba(0xf0ede608),
            editor_gutter_ink: rgb(0x969086),
            editor_gutter_active: rgb(0xddd8ce),
            editor_selection: rgba(0xd99b5238),
            diff_add_bg: rgba(0x4ebf8b1c),
            diff_add_gutter: rgba(0x4ebf8b30),
            diff_rem_bg: rgba(0xe47e771c),
            diff_rem_gutter: rgba(0xe47e7730),
            diff_hunk_bg: rgb(0x1b1f24),
            diff_hunk_ink: rgb(0x8fa9c2),
        }
    }

    /// Canonical Studio v3 Alabaster Daylight palette (`palette.css` `[data-theme="light"]`).
    pub fn alabaster_daylight() -> Self {
        Self {
            variant: ThemeVariant::AlabasterDaylight,

            well: rgb(0xe5e0d5),
            ground: rgb(0xfaf8f4),
            faint: rgb(0xeae6dc),
            surface: rgb(0xefece4),
            elevated: rgb(0xf6f4ee),
            surface_3: rgb(0xfdfcf9),
            surface_floating: rgb(0xfdfcf9),
            surface_hover: rgb(0xe8e3d8),
            surface_active: rgb(0xdfdad0),

            grid_major: rgb(0xc9c2b5),
            grid_minor: rgb(0xdfdad0),
            grid_intersect: rgb(0x9e9687),
            hairline_subtle: rgba(0x1614110f),
            hairline_faint: rgba(0x1614111a),
            hairline_active: rgba(0x16141133),

            ink_bright: rgb(0x161411),
            ink_primary: rgb(0x26231e),
            ink_secondary: rgb(0x575147),
            ink_muted: rgb(0x655e54),
            ink_disabled: rgb(0x8e877b),

            prose_ink: rgb(0x2b2722),
            prose_strong: rgb(0x12100e),
            prose_muted: rgb(0x5f594f),
            code_inline_ink: rgb(0x1e4d7b),
            code_inline_bg: rgb(0xe9eff5),
            code_inline_border: rgb(0xcbd7e3),
            code_block_bg: rgb(0xf2efe8),
            syntax_keyword: rgb(0x874f0b),
            syntax_string: rgb(0x196943),
            syntax_type: rgb(0x1e4d7b),
            syntax_fn: rgb(0x1b1815),
            syntax_number: rgb(0x8a4e00),
            syntax_comment: rgb(0x625b51),
            syntax_punctuation: rgb(0x544e45),

            pyrite: rgb(0x855512),
            pyrite_ink: rgb(0xfdfcf9),
            ok: rgb(0x1b6c46),
            warn: rgb(0x875400),
            err: rgb(0xa82a24),
            info: rgb(0x255e8f),
            ok_well: rgb(0xe4efe7),
            warn_well: rgb(0xf5ead8),
            err_well: rgb(0xf4e3e1),
            info_well: rgb(0xe3ecf5),
            tint_accent: rgba(0x8555121a),
            tint_accent_strong: rgba(0x8555122e),
            tint_ok: rgba(0x1b6c461a),
            tint_warn: rgba(0x8754001f),
            tint_err: rgba(0xa82a241c),
            tint_info: rgba(0x255e8f1a),

            scrim: rgba(0x16141157),

            syn_default: rgb(0x26231e),
            syn_keyword: rgb(0x855512),
            syn_fn: rgb(0x161411),
            syn_type: rgb(0x3e4a59),
            syn_string: rgb(0x1b6c46),
            syn_number: rgb(0x875400),
            syn_comment: rgb(0x655e54),
            syn_punct: rgb(0x575147),
            syn_attr: rgb(0x4f4539),

            editor_active_line: rgba(0x16141108),
            editor_gutter_ink: rgb(0x565249),
            editor_gutter_active: rgb(0x26231e),
            editor_selection: rgba(0x85551229),
            diff_add_bg: rgba(0x1b6c461a),
            diff_add_gutter: rgba(0x1b6c462c),
            diff_rem_bg: rgba(0xa82a241a),
            diff_rem_gutter: rgba(0xa82a242c),
            diff_hunk_bg: rgb(0xe8edf3),
            diff_hunk_ink: rgb(0x3b5875),
        }
    }

    /// Canonical Studio v3 Cordierite Galaxy palette (`theme-galaxy.css` `[data-theme="galaxy"]`).
    pub fn cordierite_galaxy() -> Self {
        Self {
            variant: ThemeVariant::CordieriteGalaxy,

            well: rgb(0x08080e),
            ground: rgb(0x0d0d16),
            faint: rgb(0x10101b),
            surface: rgb(0x131320),
            elevated: rgb(0x1a1a2b),
            surface_3: rgb(0x222238),
            surface_floating: rgb(0x1e1e32),
            surface_hover: rgb(0x26263f),
            surface_active: rgb(0x2a2a44),

            grid_major: rgb(0x302f4c),
            grid_minor: rgb(0x212136),
            grid_intersect: rgb(0x434269),
            hairline_subtle: rgba(0xdce0f50f),
            hairline_faint: rgba(0xdce0f51a),
            hairline_active: rgba(0xdce0f533),

            ink_bright: rgb(0xe4e2f2),
            ink_primary: rgb(0xcecce2),
            ink_secondary: rgb(0x9694b2),
            ink_muted: rgb(0x9391af),
            ink_disabled: rgb(0x5d5b78),

            prose_ink: rgb(0xcac7de),
            prose_strong: rgb(0xebe9f7),
            prose_muted: rgb(0x9896b5),
            code_inline_ink: rgb(0xa6c8f0),
            code_inline_bg: rgb(0x181c2e),
            code_inline_border: rgb(0x2a3250),
            code_block_bg: rgb(0x0a0a12),
            syntax_keyword: rgb(0xe0ae62),
            syntax_string: rgb(0x7cd6ab),
            syntax_type: rgb(0xa6c8f0),
            syntax_fn: rgb(0xe8e6f5),
            syntax_number: rgb(0xe3b66a),
            syntax_comment: rgb(0x8e8cad),
            syntax_punctuation: rgb(0x9a98b8),

            pyrite: rgb(0xd4a359),
            pyrite_ink: rgb(0x08080e),
            ok: rgb(0x56c28f),
            warn: rgb(0xdfaa53),
            err: rgb(0xe2737d),
            info: rgb(0x7baee3),
            ok_well: rgb(0x11241e),
            warn_well: rgb(0x261e14),
            err_well: rgb(0x28151d),
            info_well: rgb(0x151f30),
            tint_accent: rgba(0xd4a35924),
            tint_accent_strong: rgba(0xd4a3593d),
            tint_ok: rgba(0x56c28f24),
            tint_warn: rgba(0xdfaa5326),
            tint_err: rgba(0xe2737d26),
            tint_info: rgba(0x7baee324),

            scrim: rgba(0x08080eb8),

            syn_default: rgb(0xcecce2),
            syn_keyword: rgb(0xd4a359),
            syn_fn: rgb(0xe4e2f2),
            syn_type: rgb(0x9fc4eb),
            syn_string: rgb(0x72d0a4),
            syn_number: rgb(0xdfaa53),
            syn_comment: rgb(0x9391af),
            syn_punct: rgb(0x9694b2),
            syn_attr: rgb(0xb7b3d6),

            editor_active_line: rgba(0xdce0f50a),
            editor_gutter_ink: rgb(0x8e8ca9),
            editor_gutter_active: rgb(0xe4e2f2),
            editor_selection: rgba(0xd4a35938),
            diff_add_bg: rgba(0x56c28f1c),
            diff_add_gutter: rgba(0x56c28f30),
            diff_rem_bg: rgba(0xe2737d1e),
            diff_rem_gutter: rgba(0xe2737d32),
            diff_hunk_bg: rgb(0x16172a),
            diff_hunk_ink: rgb(0x8faed4),
        }
    }

    /// Calibrated 16-color mineral ANSI palette (zero harsh neon defaults).
    /// Indices 0..=7 are normal colors; 8..=15 are bright variants.
    pub fn ansi_palette(&self) -> [Rgba; 16] {
        match self.variant {
            ThemeVariant::BasaltDark => [
                rgb(0x1f1d19), // 0 black (basalt deep)
                rgb(0xc96660), // 1 red (iron oxide)
                rgb(0x5ea981), // 2 green (celadonite)
                rgb(0xd49a52), // 3 yellow (pyrite)
                rgb(0x6b9ac4), // 4 blue (slate blue)
                rgb(0xa488b8), // 5 magenta (amethyst muted)
                rgb(0x5fa4a4), // 6 cyan (chrysocolla)
                rgb(0xc8c2b6), // 7 white (warm quartz)
                rgb(0x6e685e), // 8 bright black
                rgb(0xe08078), // 9 bright red
                rgb(0x7ac79d), // 10 bright green
                rgb(0xe6b56d), // 11 bright yellow
                rgb(0x88b4dc), // 12 bright blue
                rgb(0xbca2cf), // 13 bright magenta
                rgb(0x7cc0be), // 14 bright cyan
                rgb(0xf0ede6), // 15 bright white
            ],
            ThemeVariant::AlabasterDaylight => [
                rgb(0x26231e), // 0 black
                rgb(0x9e2f2a), // 1 red
                rgb(0x1e6b46), // 2 green
                rgb(0x8a5600), // 3 yellow
                rgb(0x265985), // 4 blue
                rgb(0x6d4785), // 5 magenta
                rgb(0x1e696b), // 6 cyan
                rgb(0xd8d2c7), // 7 white (limestone)
                rgb(0x6c655a), // 8 bright black
                rgb(0xb83c36), // 9 bright red
                rgb(0x288558), // 10 bright green
                rgb(0xa66b12), // 11 bright yellow
                rgb(0x336fa3), // 12 bright blue
                rgb(0x8559a1), // 13 bright magenta
                rgb(0x298082), // 14 bright cyan
                rgb(0x161411), // 15 bright white (primary ink on light bg)
            ],
            ThemeVariant::CordieriteGalaxy => [
                rgb(0x151526), // 0 black
                rgb(0xd16b76), // 1 red
                rgb(0x5ab589), // 2 green
                rgb(0xd6a55c), // 3 yellow
                rgb(0x73a4db), // 4 blue
                rgb(0xa68ad4), // 5 magenta
                rgb(0x63b0b8), // 6 cyan
                rgb(0xc6c4dc), // 7 white
                rgb(0x646284), // 8 bright black
                rgb(0xe58690), // 9 bright red
                rgb(0x78cfa4), // 10 bright green
                rgb(0xe8bd78), // 11 bright yellow
                rgb(0x93beed), // 12 bright blue
                rgb(0xbda5e6), // 13 bright magenta
                rgb(0x82cad1), // 14 bright cyan
                rgb(0xe4e2f2), // 15 bright white
            ],
        }
    }

    /// Compute WCAG 2.1 relative luminance for an sRGB `Rgba` color.
    #[cfg(test)]
    pub fn relative_luminance(c: Rgba) -> f32 {
        fn channel(v: f32) -> f32 {
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
    }

    /// Compute WCAG 2.1 contrast ratio between two opaque colors (`>= 1.0`).
    #[cfg(test)]
    pub fn contrast_ratio(a: Rgba, b: Rgba) -> f32 {
        let la = Self::relative_luminance(a);
        let lb = Self::relative_luminance(b);
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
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

/// Linear RGBA interpolation (zero allocations, strictly theme-token derived).
#[inline]
pub fn mix_rgba(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

/// Unified accent tone for hairline mineral graphics (`MonolithIndicator`, `AgentLaunchEmblem`).
/// Gently lifts `pyrite` toward `surface_3` in Alabaster Daylight (single source of truth).
#[inline]
pub fn light_accent(theme: StudioTheme) -> Rgba {
    if theme.variant.is_light() {
        mix_rgba(theme.pyrite, theme.surface_3, 0.28)
    } else {
        theme.pyrite
    }
}

/// Build a monospace numeric/telemetry readout (`FONT_MONO` + `tabular_nums()`).
#[inline]
pub fn mono_metric(size_px: f32, color: Rgba) -> Div {
    div()
        .font_family(FONT_MONO)
        .font_features(tabular_nums())
        .text_size(px(size_px))
        .text_color(color)
}

/// Build a monospace label/version/shortcut readout (`FONT_MONO` + `tabular_nums()`).
#[inline]
pub fn mono_label(size_px: f32, color: Rgba) -> Div {
    div()
        .font_family(FONT_MONO)
        .font_features(tabular_nums())
        .text_size(px(size_px))
        .text_color(color)
}

/// Embedded Studio v3 fonts (`Schibsted Grotesk` + `CommitMono`) loaded directly from crate assets.
pub fn embedded_font_bytes() -> Vec<Cow<'static, [u8]>> {
    vec![
        Cow::Borrowed(include_bytes!(
            "../assets/fonts/SchibstedGrotesk-Regular.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../assets/fonts/SchibstedGrotesk-Italic.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../assets/fonts/SchibstedGrotesk-Medium.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../assets/fonts/SchibstedGrotesk-MediumItalic.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../assets/fonts/SchibstedGrotesk-SemiBold.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../assets/fonts/SchibstedGrotesk-SemiBoldItalic.ttf"
        )),
        Cow::Borrowed(include_bytes!("../assets/fonts/CommitMono-400-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/CommitMono-400-Italic.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/CommitMono-450-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/CommitMono-450-Italic.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/CommitMono-700-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/CommitMono-700-Italic.ttf")),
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
    fn all_three_mineral_themes_match_css_token_values() {
        let basalt = StudioTheme::basalt_dark();
        assert_eq!(u32::from(basalt.well), 0x0d0c0bff);
        assert_eq!(u32::from(basalt.ground), 0x131210ff);
        assert_eq!(u32::from(basalt.surface), 0x191815ff);
        assert_eq!(u32::from(basalt.elevated), 0x211f1cff);
        assert_eq!(u32::from(basalt.grid_major), 0x36322dff);
        assert_eq!(u32::from(basalt.grid_minor), 0x262320ff);
        assert_eq!(u32::from(basalt.ink_primary), 0xddd8ceff);
        assert_eq!(u32::from(basalt.ink_secondary), 0xa49e93ff);
        assert_eq!(u32::from(basalt.ink_muted), 0xa09a90ff);
        assert_eq!(u32::from(basalt.pyrite), 0xd99b52ff);
        assert_eq!(u32::from(basalt.err), 0xe47e77ff);
        assert_eq!(u32::from(basalt.ok), 0x4ebf8bff);
        assert_eq!(u32::from(basalt.editor_gutter_ink), 0x969086ff);

        let alabaster = StudioTheme::alabaster_daylight();
        assert_eq!(u32::from(alabaster.well), 0xe5e0d5ff);
        assert_eq!(u32::from(alabaster.ground), 0xfaf8f4ff);
        assert_eq!(u32::from(alabaster.surface), 0xefece4ff);
        assert_eq!(u32::from(alabaster.elevated), 0xf6f4eeff);
        assert_eq!(u32::from(alabaster.grid_major), 0xc9c2b5ff);
        assert_eq!(u32::from(alabaster.ink_primary), 0x26231eff);
        assert_eq!(u32::from(alabaster.ink_muted), 0x655e54ff);
        assert_eq!(u32::from(alabaster.pyrite), 0x855512ff);
        assert_eq!(u32::from(alabaster.err), 0xa82a24ff);
        assert_eq!(u32::from(alabaster.ok), 0x1b6c46ff);
        assert_eq!(u32::from(alabaster.warn), 0x875400ff);
        assert_eq!(u32::from(alabaster.editor_gutter_ink), 0x565249ff);

        let galaxy = StudioTheme::cordierite_galaxy();
        assert_eq!(u32::from(galaxy.well), 0x08080eff);
        assert_eq!(u32::from(galaxy.ground), 0x0d0d16ff);
        assert_eq!(u32::from(galaxy.surface), 0x131320ff);
        assert_eq!(u32::from(galaxy.elevated), 0x1a1a2bff);
        assert_eq!(u32::from(galaxy.grid_major), 0x302f4cff);
        assert_eq!(u32::from(galaxy.ink_bright), 0xe4e2f2ff);
        assert_eq!(u32::from(galaxy.ink_primary), 0xcecce2ff);
        assert_eq!(u32::from(galaxy.ink_muted), 0x9391afff);
        assert_eq!(u32::from(galaxy.pyrite), 0xd4a359ff);
        assert_eq!(u32::from(galaxy.err), 0xe2737dff);
        assert_eq!(u32::from(galaxy.ok), 0x56c28fff);
        assert_eq!(u32::from(galaxy.editor_gutter_ink), 0x8e8ca9ff);

        // Galaxy strict contract: lum(--ink-canvas) < 0.02 and lum(--fg-bright) < 0.95
        assert!(StudioTheme::relative_luminance(galaxy.ground) < 0.02);
        assert!(StudioTheme::relative_luminance(galaxy.ink_bright) < 0.95);
    }

    #[test]
    fn all_themes_meet_wcag_aa_contrast_invariants() {
        for variant in ThemeVariant::ALL {
            let t = variant.palette();
            let primary_on_ground = StudioTheme::contrast_ratio(t.ink_primary, t.ground);
            let bright_on_surface = StudioTheme::contrast_ratio(t.ink_bright, t.surface);
            let secondary_on_ground = StudioTheme::contrast_ratio(t.ink_secondary, t.ground);
            let muted_on_ground = StudioTheme::contrast_ratio(t.ink_muted, t.ground);
            let accent_ink_on_accent = StudioTheme::contrast_ratio(t.pyrite_ink, t.pyrite);
            assert!(
                primary_on_ground >= 7.0,
                "{:?}: primary on ground contrast {primary_on_ground:.2} < 7.0",
                variant
            );
            assert!(
                bright_on_surface >= 7.0,
                "{:?}: bright on surface contrast {bright_on_surface:.2} < 7.0",
                variant
            );
            assert!(
                secondary_on_ground >= 4.5,
                "{:?}: secondary on ground contrast {secondary_on_ground:.2} < 4.5",
                variant
            );
            assert!(
                muted_on_ground >= 4.5,
                "{:?}: muted on ground contrast {muted_on_ground:.2} < 4.5",
                variant
            );
            assert!(
                accent_ink_on_accent >= 4.5,
                "{:?}: accent_ink on accent contrast {accent_ink_on_accent:.2} < 4.5",
                variant
            );
        }
    }

    #[test]
    fn t4_wcag_aa_contrast_holds_across_all_surfaces_and_themes() {
        for variant in ThemeVariant::ALL {
            let t = variant.palette();
            let all_bgs = [
                ("well", t.well),
                ("ground", t.ground),
                ("surface", t.surface),
                ("elevated", t.elevated),
                ("surface_3", t.surface_3),
                ("surface_floating", t.surface_floating),
                ("surface_hover", t.surface_hover),
                ("surface_active", t.surface_active),
            ];
            for (bg_name, bg) in all_bgs {
                let muted = StudioTheme::contrast_ratio(t.ink_muted, bg);
                assert!(
                    muted >= 4.5,
                    "{variant:?}: ink_muted on {bg_name} = {muted:.2} < 4.5"
                );
                let err = StudioTheme::contrast_ratio(t.err, bg);
                assert!(err >= 4.5, "{variant:?}: err on {bg_name} = {err:.2} < 4.5");
                let ok = StudioTheme::contrast_ratio(t.ok, bg);
                assert!(ok >= 4.5, "{variant:?}: ok on {bg_name} = {ok:.2} < 4.5");
                let warn = StudioTheme::contrast_ratio(t.warn, bg);
                assert!(
                    warn >= 4.5,
                    "{variant:?}: warn on {bg_name} = {warn:.2} < 4.5"
                );
                let pyrite = StudioTheme::contrast_ratio(t.pyrite, bg);
                assert!(
                    pyrite >= 4.5,
                    "{variant:?}: pyrite on {bg_name} = {pyrite:.2} < 4.5"
                );
            }
            let tint_acc_on_surface = mix_rgba(t.surface, t.pyrite, t.tint_accent.a);
            assert!(
                StudioTheme::contrast_ratio(t.pyrite, tint_acc_on_surface) >= 4.5,
                "{variant:?}: pyrite on tint_accent/surface < 4.5"
            );
            let add_gutter = mix_rgba(t.well, t.ok, t.diff_add_gutter.a);
            let rem_gutter = mix_rgba(t.well, t.err, t.diff_rem_gutter.a);
            for (gname, gbg) in [
                ("well", t.well),
                ("ground", t.ground),
                ("surface", t.surface),
                ("diff_add_gutter", add_gutter),
                ("diff_rem_gutter", rem_gutter),
            ] {
                let ratio = StudioTheme::contrast_ratio(t.editor_gutter_ink, gbg);
                assert!(
                    ratio >= 4.5,
                    "{variant:?}: editor_gutter_ink on {gname} = {ratio:.2} < 4.5"
                );
            }
            assert!(StudioTheme::contrast_ratio(t.err, t.err_well) >= 4.5);
            assert!(StudioTheme::contrast_ratio(t.ok, t.ok_well) >= 4.5);
            assert!(StudioTheme::contrast_ratio(t.warn, t.warn_well) >= 4.5);
            assert!(StudioTheme::contrast_ratio(t.info, t.info_well) >= 4.5);
        }
    }

    #[test]
    fn theme_variant_settings_key_round_trips() {
        for variant in ThemeVariant::ALL {
            assert_eq!(
                ThemeVariant::from_settings_key(variant.settings_key()),
                variant
            );
        }
        assert_eq!(
            ThemeVariant::from_settings_key("dark"),
            ThemeVariant::BasaltDark
        );
        assert_eq!(
            ThemeVariant::from_settings_key("unknown"),
            ThemeVariant::BasaltDark
        );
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
        assert_eq!(RADIUS_SM, 6.0);
        assert_eq!(RADIUS_MD, 10.0);
        assert_eq!(RADIUS_LG, 14.0);
        assert_eq!(RADIUS_PILL, 999.0);
        assert_eq!(FONT_UI, "Schibsted Grotesk");
        assert_eq!(FONT_MONO, "CommitMono");
    }

    #[test]
    fn polish_2_type_spacing_icon_and_titlebar_parity_invariants() {
        // T1: strict >= 10.0 floor and monotonic 6-step scale
        let type_scale = [
            TYPE_BADGE,
            TYPE_META,
            TYPE_UI,
            TYPE_COMPACT,
            TYPE_BODY,
            TYPE_HEADING,
        ];
        assert!(type_scale.iter().all(|&s| s >= 10.0));
        assert!(type_scale.windows(2).all(|w| w[0] < w[1]));

        // T2: line-height multipliers
        assert_eq!(LH_TIGHT, 1.3);
        assert_eq!(LH_UI, 1.4);
        assert_eq!(LH_PROSE, 1.6);

        // 4px spacing ladder + 2px hairline micro-gap
        assert_eq!(
            [SPACE_HALF, SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_5, SPACE_6],
            [2.0, 4.0, 8.0, 12.0, 16.0, 20.0, 24.0]
        );
        // Control & chrome height ladder
        assert_eq!(
            [
                CONTROL_H_XS,
                CONTROL_H_SM,
                CONTROL_H_MD,
                CONTROL_H_LG,
                DRAWER_HEADER_H,
                PANE_HEADER_H,
                TITLEBAR_HEIGHT_PX
            ],
            [22.0, 26.0, 28.0, 32.0, 30.0, 34.0, 40.0]
        );
        // I1: 5-step icon scale
        assert_eq!(
            [
                crate::ui::ICON_XS,
                crate::ui::ICON_SM,
                crate::ui::ICON_MD,
                crate::ui::ICON_LG,
                crate::ui::ICON_XL
            ],
            [10.0, 12.0, 14.0, 16.0, 24.0]
        );

        // Titlebar height parity across all 3 windows (Agents, Editor, ImagePreview)
        for src in [
            include_str!("titlebar.rs"),
            include_str!("editor_window/titlebar.rs"),
            include_str!("image_preview_window.rs"),
        ] {
            let prod = src.split("mod tests {").next().unwrap_or(src);
            assert!(
                prod.contains("TITLEBAR_HEIGHT_PX"),
                "expected window titlebar to reference TITLEBAR_HEIGHT_PX"
            );
            assert!(
                !prod.contains("let titlebar_h = 36.0;"),
                "image preview must not hardcode 36px titlebar height"
            );
        }

        // 0 idle animations guarantee
        assert_eq!(
            crate::ui::motion::FrameTelemetry::new().active_animations(),
            0
        );
    }

    #[test]
    fn concentric_radius_snaps_to_skarn_tiers() {
        assert_eq!(concentric_radius(RADIUS_LG, SPACE_1), RADIUS_MD);
        assert_eq!(concentric_radius(RADIUS_LG, SPACE_2), RADIUS_SM);
        assert_eq!(concentric_radius(RADIUS_MD, SPACE_1), RADIUS_SM);
        assert_eq!(concentric_radius(RADIUS_SM, SPACE_1), RADIUS_1);
        assert_eq!(concentric_radius(RADIUS_SM, SPACE_HALF), RADIUS_2);
        // Floors safely at RADIUS_1 when padding meets or exceeds outer radius.
        assert_eq!(concentric_radius(RADIUS_2, SPACE_1), RADIUS_1);
        assert_eq!(concentric_radius(RADIUS_1, SPACE_2), RADIUS_1);
    }

    #[test]
    fn markdown_readability_and_syntax_tokens_meet_wcag_aa_across_all_themes() {
        for variant in ThemeVariant::ALL {
            let t = variant.palette();
            for (name, fg, bg, floor) in [
                ("prose_ink on ground", t.prose_ink, t.ground, 4.5),
                ("prose_strong on ground", t.prose_strong, t.ground, 7.0),
                ("prose_muted on ground", t.prose_muted, t.ground, 4.5),
                ("prose_ink on surface", t.prose_ink, t.surface, 4.5),
                ("prose_strong on surface", t.prose_strong, t.surface, 7.0),
                (
                    "code_inline_ink on code_inline_bg",
                    t.code_inline_ink,
                    t.code_inline_bg,
                    4.5,
                ),
                (
                    "syntax_keyword on code_block_bg",
                    t.syntax_keyword,
                    t.code_block_bg,
                    4.5,
                ),
                (
                    "syntax_string on code_block_bg",
                    t.syntax_string,
                    t.code_block_bg,
                    4.5,
                ),
                (
                    "syntax_type on code_block_bg",
                    t.syntax_type,
                    t.code_block_bg,
                    4.5,
                ),
                (
                    "syntax_fn on code_block_bg",
                    t.syntax_fn,
                    t.code_block_bg,
                    4.5,
                ),
                (
                    "syntax_number on code_block_bg",
                    t.syntax_number,
                    t.code_block_bg,
                    4.5,
                ),
                (
                    "syntax_comment on code_block_bg",
                    t.syntax_comment,
                    t.code_block_bg,
                    4.5,
                ),
                (
                    "syntax_punctuation on code_block_bg",
                    t.syntax_punctuation,
                    t.code_block_bg,
                    4.5,
                ),
            ] {
                let ratio = StudioTheme::contrast_ratio(fg, bg);
                assert!(
                    ratio >= floor,
                    "{variant:?}: {name} contrast {ratio:.2} < {floor}"
                );
            }
            // Visual separation: prose_strong must exceed prose_ink contrast,
            // and inline code ink must differ from flat prose_ink.
            assert_ne!(t.code_inline_ink, t.prose_ink);
            assert_ne!(t.code_inline_bg, t.ground);
            assert!(
                StudioTheme::contrast_ratio(t.prose_strong, t.ground)
                    > StudioTheme::contrast_ratio(t.prose_ink, t.ground),
                "{variant:?}: prose_strong must step up contrast above prose_ink"
            );
        }
        let galaxy = StudioTheme::cordierite_galaxy();
        assert!(StudioTheme::relative_luminance(galaxy.prose_strong) < 0.95);
    }
}
