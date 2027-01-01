mod path;
mod registry;
mod schema;

pub const MAX_RAW_PAYLOAD_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_PATH_LEN: usize = 4096;
pub const MAX_CONTENT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_EVIDENCE_REFS: usize = 64;

pub use path::{
    canonical_root, de_verbatim, is_secret_path, is_within, rel_display, resolve_rooted, same_path,
};
pub use registry::{ActionRegistry, ActionSpec, ValidatedAction, ValidatedDecision};
pub use schema::{
    is_simple_allowlisted_command, parse_provider_json_strict, validate_decision_result,
};
