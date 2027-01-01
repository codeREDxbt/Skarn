use serde::{Deserialize, Serialize};
use skarn_decision::{DecisionPhase, PermissionMode, RiskLevel, RoutingExplanation};

use super::super::tools::bash;
use super::super::ApprovalCard;
use crate::chat_types::ToolResult;

/// What the router produced for one tool call: a finished result, or a
/// card the user must approve before execution proceeds.
#[derive(Debug, Clone, PartialEq)]
pub enum ToolOutcome {
    /// The tool ran (read tools, auto-approved allowlisted bash) — carry
    /// the result straight into the conversation.
    Ready(ToolResult),
    /// The tool is side-effecting: build the card, park the loop
    /// (§17.4). Execution happens on the approval reply.
    NeedsApproval(ApprovalCard),
}

/// A validated `run_workflow` argument set (§18.1/§18.2): exactly what the
/// confirmation card shows and what [`execute_approved`] re-validates on
/// the approval reply. This router validates the payload, not JavaScript
/// syntax or command extraction. The desktop and `crates/skarn-workflow`
/// independently extract script commands and reject any outside the grant.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowPlan {
    /// Workflow name, unique within the run.
    pub name: String,
    /// The complete script body (≤ [`WORKFLOW_SCRIPT_MAX_BYTES`]).
    pub script: String,
    /// The model-supplied `world.run` command literals, deduped in supplied
    /// order. This list is not trusted as an extraction from `script`.
    pub commands: Vec<String>,
    /// Workflow-level cost cap in USD.
    pub max_cost_usd: f64,
}

/// The router's slice of the `agent.*` settings (§17.5): the bash shell
/// and the auto-approve allowlist. Mirrors `skarn-settings`'s
/// `AgentSettings` shell/auto_approve_commands fields (the loop-cap
/// fields are 5c's); the app maps its loaded settings into this at
/// ToolContext construction. Serde defaults match §17.5 so the `agent`
/// JSON object deserializes directly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentToolSettings {
    /// Non-allowlisted shell commands require explicit workspace trust.
    #[serde(default)]
    pub workspace_trusted: bool,
    /// §17.5: PowerShell — `pwsh` if installed, else `powershell`. Empty
    /// means auto-resolve; any other value is used verbatim.
    #[serde(default)]
    pub shell: String,
    /// §17.5: read-only commands that auto-run without a card. Prefix
    /// match, user-editable; defaults are §17.5's list.
    #[serde(default = "default_auto_approve_commands")]
    pub auto_approve_commands: Vec<String>,
    /// §17.1 `web_search`: the optional Brave Search API key (DuckDuckGo
    /// Lite is the no-key default). The orchestrator/app wires this from
    /// its own storage — the router never reads settings or the keyring.
    /// `skip_serializing` so a key handed in can never round-trip into a
    /// persisted settings file (§17.2: the key never leaves the client).
    #[serde(default, skip_serializing)]
    pub brave_api_key: Option<String>,
    /// Stage 3: workspace/global `local_only` privacy mode.
    #[serde(default)]
    pub local_only: bool,
}

fn default_auto_approve_commands() -> Vec<String> {
    [
        "git status",
        "git diff",
        "git log",
        "git show",
        "ls",
        "dir",
        "cat",
        "type",
        "Get-Content",
        "Get-ChildItem",
        "cargo check",
        "cargo build",
        "cargo test",
        "cargo clippy",
        "cargo tree",
        "node --version",
        "rustc --version",
        "where",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

impl Default for AgentToolSettings {
    fn default() -> Self {
        Self {
            workspace_trusted: false,
            shell: String::new(),
            auto_approve_commands: default_auto_approve_commands(),
            brave_api_key: None,
            local_only: false,
        }
    }
}

/// Decision-engine trace emitted for each routed/executed tool call.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolDecisionTrace {
    pub call_id: String,
    pub action_id: String,
    pub risk: RiskLevel,
    pub phase: DecisionPhase,
    pub explanation: RoutingExplanation,
    pub candidate_probabilities: Vec<skarn_decision::CandidateProbability>,
    pub evidence_items: Vec<skarn_decision::EvidenceItem>,
    pub validation_errors: Vec<skarn_decision::ValidationError>,
    pub risk_reasons: Vec<String>,
}

impl ToolDecisionTrace {
    pub fn simple(
        call_id: impl Into<String>,
        action_id: impl Into<String>,
        risk: RiskLevel,
        phase: DecisionPhase,
        explanation: RoutingExplanation,
    ) -> Self {
        Self {
            call_id: call_id.into(),
            action_id: action_id.into(),
            risk,
            phase,
            explanation,
            candidate_probabilities: Vec::new(),
            evidence_items: Vec::new(),
            validation_errors: Vec::new(),
            risk_reasons: Vec::new(),
        }
    }

    pub fn with_risk_reasons(mut self, reasons: Vec<String>) -> Self {
        self.risk_reasons = reasons;
        self
    }
}

/// Derive concise, human-readable risk reasons for an approval card.
pub fn card_risk_reasons(card: &ApprovalCard) -> Vec<String> {
    match card {
        ApprovalCard::Diff { .. } => vec!["Modifies workspace file".to_owned()],
        ApprovalCard::Delete { .. } => vec!["Deletes file from workspace".to_owned()],
        ApprovalCard::Command { command } => {
            let class = bash::classify_bash_command(command);
            if !class.risk_reasons.is_empty() {
                class.risk_reasons.into_iter().map(str::to_owned).collect()
            } else if class.risk >= RiskLevel::High {
                vec!["High-risk shell command".to_owned()]
            } else {
                vec!["Runs shell command".to_owned()]
            }
        }
        ApprovalCard::Workflow { .. } => vec!["Runs multi-step workflow".to_owned()],
        ApprovalCard::Plan { .. } => vec!["Requires plan review".to_owned()],
        ApprovalCard::Question(_) => Vec::new(),
    }
}

/// Compact atomic encoding for [`PermissionMode`] shared across live turns.
pub const fn encode_permission_mode(mode: PermissionMode) -> u8 {
    match mode {
        PermissionMode::ReadOnly => 0,
        PermissionMode::Review => 1,
        PermissionMode::Auto => 2,
        PermissionMode::Autopilot => 3,
    }
}

/// Inverse of [`encode_permission_mode`] (fails closed to `Review`).
pub const fn decode_permission_mode(raw: u8) -> PermissionMode {
    match raw {
        0 => PermissionMode::ReadOnly,
        1 => PermissionMode::Review,
        2 => PermissionMode::Auto,
        3 => PermissionMode::Autopilot,
        _ => PermissionMode::Review,
    }
}
