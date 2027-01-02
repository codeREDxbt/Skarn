//! Reusable Studio v3 internal UI primitive layer for `skarn-gpui` (Stages G3–G6).

pub mod brand_icon;
pub mod context_menu;
pub mod icons;
pub mod launch_emblem;
pub mod motion;
pub mod primitives;
pub mod startup_intro;

pub use brand_icon::{
    brand_for_model, brand_for_plane, brand_for_provider, render_brand_icon, BrandId, BRAND_MD,
    BRAND_SM,
};

#[cfg(test)]
pub use context_menu::register_context_menu_keybindings;
pub use context_menu::{ContextMenuEntry, ContextMenuItem, StudioContextMenu};
pub use icons::{
    icon, spinner_icon, StudioAssetSource, StudioIcon, ICON_LG, ICON_MD, ICON_SM, ICON_XL, ICON_XS,
};
pub use launch_emblem::{
    elapsed_secs_since_ms, format_launch_meta, launch_title, AgentLaunchEmblem,
};
pub use primitives::{
    studio_tooltip, ButtonVariant, CalloutTone, MonolithIndicator, MonolithState, StudioButton,
    StudioCallout, StudioEmptyState, StudioEyebrow, StudioKeycap, StudioModal, StudioPopover,
    StudioTextInput, StudioToggleRow,
};
