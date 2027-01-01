use serde_json::{Map, Value};

use crate::chat_types::ToolSpec;

/// §18.1: the `run_workflow` script body cap (64 KiB, measured in bytes).
pub const WORKFLOW_SCRIPT_MAX_BYTES: usize = 64 * 1024;

/// §18.1: the default workflow-level cost cap (`workflow.max_cost_usd`).
/// Used when the model omits `max_cost_usd`; the card always shows a
/// concrete cap.
pub const WORKFLOW_DEFAULT_MAX_COST_USD: f64 = 5.0;

/// One confirmed `world.run` command literal's cap. The command set is a
/// grant the user reviews line by line, so each line stays short and
/// single-line.
pub const WORKFLOW_COMMAND_MAX_BYTES: usize = 2048;

/// The confirmed command set's cap — bounded like §18.1's 256-step cap so
/// a card stays reviewable.
pub const WORKFLOW_MAX_COMMANDS: usize = 256;

/// The stable marker in a `run_workflow` confirmation acknowledgment.
/// It does not indicate that the engine started or completed a run.
pub const WORKFLOW_CONFIRMED: &str = "workflow confirmed";

/// The fixed tool manifest (ARCHITECTURE.md §17.1 — the list is closed;
/// adding a tool is an architecture change, not a code change).
///
/// Manifest v2 (§18.4) is additive: the ten §17.1 tools plus
/// `run_workflow`, the first exercise of §17.1's "versioned with the
/// app" clause.
///
/// Descriptions tell the model the workspace-rooted path contract and
/// the approval behavior, so it uses the tools correctly on the first
/// try.
pub fn tool_manifest() -> Vec<ToolSpec> {
    let mut manifest = vec![
        ToolSpec::new(
            "read_file",
            "Read a text file from the workspace (≤4MB). Use start_line/end_line \
             (1-based, inclusive) to read slices of long files.",
            json_schema(
                [
                    ("path", "string"),
                    ("start_line", "integer"),
                    ("end_line", "integer"),
                ],
                ["path"],
            ),
        ),
        ToolSpec::new(
            "list_dir",
            "List one directory's direct entries (hidden and gitignored entries \
             are skipped). Paths are workspace-relative.",
            json_schema([("path", "string")], ["path"]),
        ),
        ToolSpec::new(
            "fuzzy_find",
            "Fuzzy-match file paths across the workspace by name; returns the \
             best-ranked matches as workspace-relative paths.",
            json_schema([("query", "string")], ["query"]),
        ),
        ToolSpec::new(
            "search_files",
            "Search all workspace files for a literal substring \
             (case-insensitive); returns `path:line: text` hits.",
            json_schema([("query", "string")], ["query"]),
        ),
        ToolSpec::new(
            "write_file",
            "Create a file (or overwrite an existing one) with full content. \
             The user approves a diff before anything is written; creating a \
             file is shown as all additions. Empty content is refused for a \
             non-empty file (use `delete_file` to delete); an overwrite keeps \
             the previous bytes in a sibling `.<name>.skarn-bak` file.",
            json_schema(
                [("path", "string"), ("content", "string")],
                ["path", "content"],
            ),
        ),
        ToolSpec::new(
            "edit_file",
            "Edit a file by replacing an exact substring. Copy old_str exactly \
             from the file (read_file first); include enough surrounding \
             context to make it unique, or set replace_all to replace every \
             occurrence. The user approves a diff before anything is written.",
            json_schema(
                [
                    ("path", "string"),
                    ("old_str", "string"),
                    ("new_str", "string"),
                    ("replace_all", "boolean"),
                ],
                ["path", "old_str", "new_str"],
            ),
        ),
        ToolSpec::new(
            "delete_file",
            "Delete a file (git-tracked files are recoverable through git). The \
             user approves before anything is deleted. Directories are \
             refused — delete files one by one.",
            json_schema([("path", "string")], ["path"]),
        ),
        ToolSpec::new(
            "bash",
            "Run a shell command (PowerShell). cwd defaults to the workspace \
             root and must stay inside it. timeout_secs: 1-600 (default 120) \
             — the child is killed on timeout. Read-only commands (git \
             status, cargo check, …) auto-run; everything else needs user \
             approval. Output is capped at 256KB.",
            json_schema(
                [
                    ("command", "string"),
                    ("timeout_secs", "integer"),
                    ("cwd", "string"),
                ],
                ["command"],
            ),
        ),
        ToolSpec::new(
            "web_search",
            "Search the web; returns a numbered list of results (title + URL).",
            json_schema([("query", "string")], ["query"]),
        ),
        ToolSpec::new(
            "web_fetch",
            "Fetch an http/https URL as text (≤256KB). Private and reserved \
             addresses are refused.",
            json_schema([("url", "string")], ["url"]),
        ),
        // -- §18.4 manifest v2: the one additive tool ---------------------
        ToolSpec::new(
            "run_workflow",
            "Write a JavaScript workflow that orchestrates subagents and \
             deterministic command gates, then run it once the user confirms. \
             The script executes against Skarn's fixed workflow facade only: \
             agent(name?, persona?) -> { ask(type?, instructions) }, \
             phase(name), world.run(cmd, args, { timeoutMs? }), \
             files.glob/grep/read, git.changedFiles/diff/status/log, \
             report(item, artifactId?), artifact.markdown/file, and \
             log(message). There is no fetch, fs, process, network, or \
             timers. `commands` must list the exact `world.run` command \
             literals the script may spawn; a command assembled at runtime \
             fails the run. The user is shown the full script, this command \
             set, and the cost cap and must confirm before any part of the \
             workflow runs — that confirmation never pre-approves a \
             subagent's writes. Script body ≤64 KiB; max_cost_usd defaults \
             to 5.",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Workflow name, unique within the run (resume keys steps by it)."
                    },
                    "script": {
                        "type": "string",
                        "description": "The complete JavaScript workflow body (≤64 KiB), written against the fixed facade."
                    },
                    "commands": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "The exact `world.run` command literals the script may spawn. Shown to the user for confirmation."
                    },
                    "max_cost_usd": {
                        "type": "number",
                        "description": "Workflow-level cost cap in USD, checked between steps (default 5)."
                    }
                },
                "required": ["name", "script", "commands"],
            }),
        ),
        // -- Phase 9b / manifest v3: plan mode + real todos ----------------
        ToolSpec::new(
            "enter_plan_mode",
            "Switch this session to plan mode before a non-trivial change. While \
             planning, every write, delete, bash command, and workflow is \
             structurally refused with a `plan mode is active` error; read, web, \
             and todo tools still work. Explore, then propose the plan with \
             `exit_plan_mode`.",
            json_schema([], []),
        ),
        ToolSpec::new(
            "exit_plan_mode",
            "Propose a plan and ask the user to approve it. `plan` is the ordered \
             step list (1-32 single-line steps); `summary` is optional context. \
             The user sees an approval card with Approve and Revise. Approving \
             flips the session to execution — writes still need their own diff \
             cards. Denying or revising keeps the session in plan mode; revise \
             the plan and call this tool again.",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "plan": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Ordered plan steps (1-32 single-line strings)."
                    },
                    "summary": {
                        "type": "string",
                        "description": "Optional one-paragraph summary of the plan (≤2000 bytes)."
                    }
                },
                "required": ["plan"],
            }),
        ),
        ToolSpec::new(
            "todo_read",
            "Read the session's stored todo list. Todos persist across turns and \
             hydrate from the session snapshot.",
            json_schema([], []),
        ),
        ToolSpec::new(
            "todo_write",
            "Replace the session's todo list with a validated list (≤64 items). \
             Each item is { title, status?, active_form? } with status one of `pending`, \
             `in_progress`, `completed`, `blocked` (default `pending`). Returns the stored \
             list; nothing is reported unless it was stored. Use this to keep \
             live progress while executing.",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "title": { "type": "string" },
                                "active_form": { "type": "string" },
                                "status": {
                                    "type": "string",
                                    "enum": ["pending", "in_progress", "completed", "blocked"]
                                }
                            },
                            "required": ["title"]
                        },
                        "description": "The complete replacement list (empty clears it)."
                    }
                },
                "required": ["todos"],
            }),
        ),
        // -- Phase 9e: background subagent completion wait ------------------
        crate::agent::subagent::wait_tool_spec(),
        // -- §19.3/§19.4: subagents and structured escalations -------------
        ToolSpec::new(
            "spawn_subagent",
            "Spawn a child agent with its own conversation and §17.3 turn caps. \
             `policy` is `read-only` (read tools only; no write/bash tool exists) \
             or `full` (the §17.1 tools; writes and non-allowlisted bash still \
             park on approval cards in this session). `background` defaults to \
             false: the call waits for the child's result. A background child \
             returns its id immediately and reports completion later; use \
             `wait` to collect it. Children cannot spawn further children.",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "policy": {
                        "type": "string",
                        "enum": ["read-only", "full"],
                        "description": "Structural tool policy (`read-only` or `full`)."
                    },
                    "mission": {
                        "type": "string",
                        "description": "What the child must accomplish. Include the evidence it should return."
                    },
                    "background": {
                        "type": "boolean",
                        "description": "Run in the background and return immediately (default false)."
                    },
                    "name": {
                        "type": "string",
                        "description": "Optional stable child name for the transcript."
                    }
                },
                "required": ["policy", "mission"]
            }),
        ),
        ToolSpec::new(
            "send_message",
            "Steer a running spawned subagent. The text is delivered as the \
             child's next user turn in FIFO order; a child that already \
             finished cannot be resumed. The child keeps its own conversation \
             and policy.",
            json_schema(
                [("subagent_id", "string"), ("message", "string")],
                ["subagent_id", "message"],
            ),
        ),
        ToolSpec::new(
            "ask_user_question",
            "Ask the user one or more structured questions and wait for the answer. \
             Each question carries 0-4 options with descriptions; free text is \
             available unless `allow_free_text` is false. The turn parks on the \
             normal approval channel and resumes with the user's answer as this \
             tool's result. Prefer one focused question over a batch.",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "questions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "question": {
                                    "type": "string",
                                    "description": "The question text."
                                },
                                "options": {
                                    "type": "array",
                                    "minItems": 0,
                                    "maxItems": 4,
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "label": { "type": "string" },
                                            "description": { "type": "string" }
                                        },
                                        "required": ["label"]
                                    }
                                },
                                "allow_free_text": {
                                    "type": "boolean",
                                    "description": "Whether the user may type a free-text answer (default true)."
                                }
                            },
                            "required": ["question"]
                        }
                    }
                },
                "required": ["questions"]
            }),
        ),
    ];
    let mut alias = manifest
        .iter()
        .find(|tool| tool.name == "todo_write")
        .expect("todo tool")
        .clone();
    alias.name = "manage_todo".into();
    manifest.push(alias);
    manifest
}

/// Build a JSON-Schema object from `(name, type)` property pairs and the
/// required list.
fn json_schema(
    props: impl IntoIterator<Item = (&'static str, &'static str)>,
    required: impl IntoIterator<Item = &'static str>,
) -> Value {
    let properties: Map<String, Value> = props
        .into_iter()
        .map(|(name, ty)| {
            (
                name.to_owned(),
                serde_json::json!({ "type": ty, "description": format!("`{name}` ({ty})") }),
            )
        })
        .collect();
    let required: Vec<String> = required.into_iter().map(str::to_owned).collect();
    serde_json::json!({
        "type": "object",
        "properties": properties,
        "required": required,
    })
}
