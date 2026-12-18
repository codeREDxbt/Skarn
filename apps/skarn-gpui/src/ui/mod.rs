//! Reusable Studio v3 internal UI primitive layer for `skarn-gpui` (Stages G3–G6).

pub mod icons;
pub mod primitives;

pub use icons::{icon, StudioAssetSource, StudioIcon};
pub use primitives::{
    ButtonVariant, CalloutTone, StudioButton, StudioCallout, StudioEmptyState, StudioModal,
    StudioPopover, StudioTextInput,
};
