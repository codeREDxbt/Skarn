//! The tool router (ARCHITECTURE.md §17.1, §17.2) — Phase 5b's file.
//!
//! Maps a [`ToolCall`] to an implementation over `skarn-core`,
//! `skarn-fs`, runtime fs, and `tokio::process`. Read-type tools
//! (`read_file`, `list_dir`, `fuzzy_find`, `search_files`) and
//! allowlisted `bash` (§17.5) execute immediately →
//! [`ToolOutcome::Ready`]. `write_file` / `edit_file` / `delete_file` /
//! non-allowlisted `bash` build an [`ApprovalCard`](super::ApprovalCard)
//! → [`ToolOutcome::NeedsApproval`] and the loop parks (§17.4) until the
//! user decides; [`execute_approved`] is the *only* path that then
//! executes them. A `Ready` outcome for a side-effecting tool is a
//! security bug — the split is tested.
//!
//! Manifest v2 (§18.4) adds `run_workflow`, whose card is the §18.1
//! confirmation moment: the script body, the model-supplied `world.run`
//! command set, and the cost cap. An approved call returns a confirmation
//! acknowledgment, not an execution result. The desktop starts the engine
//! separately through `workflow_run`; it parses the script and checks its
//! extracted commands against the supplied set before spawning. The engine
//! in `crates/skarn-workflow` repeats that check before execution.
//!
//! Arguments are parsed here from the call's raw JSON-arguments string
//! against each tool's schema (§17.6: "parsed against the tool's schema
//! by the router, never by the wire layer"); malformed or missing
//! arguments become model-visible error results, as do unknown tools
//! (§17.1's manifest is closed).
//!
//! The guards themselves live beside the code they bound —
//! [`tools::fs::resolve_rooted`] (path rooting), [`tools::bash`] (env,
//! timeout, output cap) — each with its own test citing its §.

mod approved;
mod args;
mod context;
mod manifest;
mod route;
mod route_read;
mod route_shell;
mod route_write;
mod types;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub use approved::workflow_confirmed_result;
pub use approved::{denied_result, execute_approved, plan_approved_result, revise_plan_result};
pub use context::ToolContext;
pub use manifest::tool_manifest;
pub use route::execute_tool;
#[cfg(test)]
pub use types::WorkflowPlan;
pub use types::{
    card_risk_reasons, decode_permission_mode, encode_permission_mode, AgentToolSettings,
    ToolDecisionTrace, ToolOutcome,
};
