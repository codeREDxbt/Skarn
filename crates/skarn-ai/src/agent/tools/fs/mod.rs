//! The filesystem tools (ARCHITECTURE.md §17.1) — Phase 5b's file.
//!
//! Read tools (`read_file`, `list_dir`, `fuzzy_find`, `search_files`)
//! execute immediately and return their output. Write tools (`write_file`,
//! `edit_file`, `delete_file`) are **planned, never executed, here**: the
//! router turns the plan into an [`ApprovalCard`](crate::agent::ApprovalCard)
//! and the loop parks (§17.4); only [`apply_write`] / [`apply_edit`] /
//! [`apply_delete`] — called by the router's `execute_approved` after the
//! user's decision — touch disk. A Ready outcome for a side-effecting tool
//! would be a security bug, so planning and application are separate
//! functions with separate tests.
//!
//! Guards in this file (each has its own test, citing its §):
//! - **Path rooting** (§17.2): [`resolve_rooted`].
//! - **Read cap** (§17.2 "Bounded I/O"): [`MAX_READ_BYTES`] on reads.
//! - **Write cap** (§17.2 / brief): [`MAX_READ_BYTES`] on writes — an
//!   approved write larger than 4MB is refused.
//! - **Output truncation** (§17.2): listings are capped at
//!   [`super::MAX_OUTPUT_BYTES`] with a visible notice.

mod diff;
mod paths;
mod read;
mod write;

#[cfg(test)]
mod tests;

pub(crate) use paths::{
    cap_output, de_verbatim, is_policy_path_rejection, reject_secret, rel_display, resolve_rooted,
};
pub(crate) use read::{fuzzy_find, list_dir, read_file, search_files};
#[cfg(test)]
pub(crate) use write::{apply_delete, apply_edit, apply_write};
pub(crate) use write::{
    apply_delete_cas, apply_edit_cas, apply_write_cas, capture_file_precondition, plan_edit,
    plan_write, EditRequest, ExpectedFilePrecondition,
};
