use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::types::{ActionClass, RiskLevel};

#[derive(Clone, Debug)]
pub struct ActionSpec {
    pub action_id: &'static str,
    pub action_class: ActionClass,
    pub min_risk: RiskLevel,
    pub is_mutating: bool,
    pub allowed_arg_keys: &'static [&'static str],
    pub required_arg_keys: &'static [&'static str],
}

#[derive(Clone, Debug)]
pub struct ActionRegistry {
    specs: BTreeMap<String, ActionSpec>,
}

impl Default for ActionRegistry {
    fn default() -> Self {
        let mut specs = BTreeMap::new();
        let list = [
            ActionSpec {
                action_id: "read_file",
                action_class: ActionClass::ReadInspect,
                min_risk: RiskLevel::Low,
                is_mutating: false,
                allowed_arg_keys: &["path", "start_line", "end_line"],
                required_arg_keys: &["path"],
            },
            ActionSpec {
                action_id: "list_dir",
                action_class: ActionClass::ReadInspect,
                min_risk: RiskLevel::Low,
                is_mutating: false,
                allowed_arg_keys: &["path", "max_depth"],
                required_arg_keys: &[],
            },
            ActionSpec {
                action_id: "fuzzy_find",
                action_class: ActionClass::ReadInspect,
                min_risk: RiskLevel::Low,
                is_mutating: false,
                allowed_arg_keys: &["query", "path"],
                required_arg_keys: &["query"],
            },
            ActionSpec {
                action_id: "search_files",
                action_class: ActionClass::ReadInspect,
                min_risk: RiskLevel::Low,
                is_mutating: false,
                allowed_arg_keys: &["pattern", "path"],
                required_arg_keys: &["pattern"],
            },
            ActionSpec {
                action_id: "write_file",
                action_class: ActionClass::FileEdit,
                min_risk: RiskLevel::Medium,
                is_mutating: true,
                allowed_arg_keys: &["path", "content"],
                required_arg_keys: &["path", "content"],
            },
            ActionSpec {
                action_id: "edit_file",
                action_class: ActionClass::FileEdit,
                min_risk: RiskLevel::Medium,
                is_mutating: true,
                allowed_arg_keys: &["path", "old_str", "new_str", "replace_all"],
                required_arg_keys: &["path", "old_str", "new_str"],
            },
            ActionSpec {
                action_id: "delete_file",
                action_class: ActionClass::FileDelete,
                min_risk: RiskLevel::High,
                is_mutating: true,
                allowed_arg_keys: &["path"],
                required_arg_keys: &["path"],
            },
            ActionSpec {
                action_id: "bash_allowlisted",
                action_class: ActionClass::CommandAllowlisted,
                min_risk: RiskLevel::Low,
                is_mutating: false,
                allowed_arg_keys: &["command"],
                required_arg_keys: &["command"],
            },
            ActionSpec {
                action_id: "bash_gated",
                action_class: ActionClass::CommandGated,
                min_risk: RiskLevel::High,
                is_mutating: true,
                allowed_arg_keys: &["command"],
                required_arg_keys: &["command"],
            },
            ActionSpec {
                action_id: "run_workflow",
                action_class: ActionClass::Workflow,
                min_risk: RiskLevel::High,
                is_mutating: true,
                allowed_arg_keys: &["workflow_id", "inputs"],
                required_arg_keys: &["workflow_id"],
            },
            ActionSpec {
                action_id: "exit_plan_mode",
                action_class: ActionClass::PlanControl,
                min_risk: RiskLevel::High,
                is_mutating: false,
                allowed_arg_keys: &["summary"],
                required_arg_keys: &[],
            },
            ActionSpec {
                action_id: "ask_user_question",
                action_class: ActionClass::Question,
                min_risk: RiskLevel::Low,
                is_mutating: false,
                allowed_arg_keys: &["question", "options"],
                required_arg_keys: &["question"],
            },
        ];
        for spec in list {
            specs.insert(spec.action_id.to_owned(), spec);
        }
        Self { specs }
    }
}

impl ActionRegistry {
    pub fn get(&self, action_id: &str) -> Option<&ActionSpec> {
        self.specs.get(action_id)
    }

    pub fn contains(&self, action_id: &str) -> bool {
        self.specs.contains_key(action_id)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ValidatedAction {
    pub action_id: String,
    pub action_class: ActionClass,
    pub effective_risk: RiskLevel,
    pub is_mutating: bool,
    pub target_rel_path: Option<String>,
    pub resolved_path: Option<PathBuf>,
    pub args: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ValidatedDecision {
    Action(ValidatedAction),
    Choice {
        option_id: String,
        action_id: Option<String>,
        effective_risk: RiskLevel,
    },
    Binary {
        accepted: bool,
        effective_risk: RiskLevel,
    },
    Score {
        score: f64,
        effective_risk: RiskLevel,
    },
}
