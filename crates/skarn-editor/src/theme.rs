//! Design tokens for the editor pane.
//!
//! A re-export of the leaf token crate `skarn-tokens` (the typed
//! DESIGN_TOKENS.md §11 contract). This module existed as a value-exact
//! *mirror* of `skarn-ui`'s theme in Phase 1, because PLAN.md §5's
//! dependency direction (`skarn-ui` → `skarn-editor`) made importing it a
//! cargo cycle. Phase 2 hoisted the constants into `skarn-tokens`, which
//! both crates import — one source of truth, no mirror to keep in sync.

pub use skarn_tokens::{color, font, radius, type_scale};
