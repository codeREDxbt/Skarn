//! Reusable Studio v3 UI Primitives for `skarn-gpui`.
//!
//! Strict anti-slop discipline: matte surfaces, 1px architectural hairlines,
//! concentric radii (`4px` / `6px` / `10px` / `14px`), zero glow/glass effects.

use gpui::{actions, App, KeyBinding};

mod controls;
mod monolith;
mod overlays;
mod text_input;
mod text_input_render;

#[cfg(test)]
mod tests;

pub use self::controls::{
    ButtonVariant, CalloutTone, StudioButton, StudioCallout, StudioEmptyState, StudioEyebrow,
    StudioKeycap, StudioToggleRow,
};
pub use self::monolith::{MonolithIndicator, MonolithState};
pub use self::overlays::{studio_tooltip, StudioModal, StudioPopover};
pub use self::text_input::StudioTextInput;

#[cfg(test)]
pub(crate) use self::tests::cases::{
    begin_row_bounds_capture, take_row_bounds_capture, RowBoundsSnapshot,
};

// ---------------------------------------------------------------------------
// Keybindings for reusable single-line `StudioTextInput`
// ---------------------------------------------------------------------------

actions!(
    studio_input,
    [
        InputSubmit,
        InputCancel,
        InputBackspace,
        InputDelete,
        InputLeft,
        InputRight,
        InputSelectLeft,
        InputSelectRight,
        InputSelectAll,
        InputHome,
        InputEnd,
        InputPaste,
        InputCopy,
        InputCut,
    ]
);

pub fn register_input_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("enter", InputSubmit, Some("StudioTextInput")),
        KeyBinding::new("escape", InputCancel, Some("StudioTextInput")),
        KeyBinding::new("backspace", InputBackspace, Some("StudioTextInput")),
        KeyBinding::new("delete", InputDelete, Some("StudioTextInput")),
        KeyBinding::new("left", InputLeft, Some("StudioTextInput")),
        KeyBinding::new("right", InputRight, Some("StudioTextInput")),
        KeyBinding::new("shift-left", InputSelectLeft, Some("StudioTextInput")),
        KeyBinding::new("shift-right", InputSelectRight, Some("StudioTextInput")),
        KeyBinding::new("home", InputHome, Some("StudioTextInput")),
        KeyBinding::new("end", InputEnd, Some("StudioTextInput")),
        KeyBinding::new("ctrl-a", InputSelectAll, Some("StudioTextInput")),
        KeyBinding::new("ctrl-v", InputPaste, Some("StudioTextInput")),
        KeyBinding::new("ctrl-c", InputCopy, Some("StudioTextInput")),
        KeyBinding::new("ctrl-x", InputCut, Some("StudioTextInput")),
    ]);
}
