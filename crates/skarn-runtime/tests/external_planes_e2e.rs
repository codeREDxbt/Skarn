//! Real OS subprocess end-to-end tests for Skarn's external execution planes:
//! - Claude Agent CLI (`ExternalCliPlane`, one-shot NDJSON `stream-json`)
//! - OpenAI Codex App Server (`CodexAppServerPlane`, bidirectional JSON-RPC)
//! - ACP v1 (`AcpPlane`, Antigravity/Gemini/Custom JSON-RPC 2.0)
//!
//! Zero real vendor CLIs, zero Python/Node, zero network calls: each test
//! re-execs `std::env::current_exe()` in a dedicated fake-server mode selected
//! by `SKARN_FAKE_PLANE_MODE`.

use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use skarn_protocol::{
    AgentModeDto, AgentRequestDto, ApprovalId, DecisionDto, FrontendCommand, FrontendEvent,
    PlaneCapabilities, PlaneDescriptor, PlaneId, PlaneKind, ProtocolErrorDto, RequestEnvelope,
    RequestId, SessionId, WorkspaceId, WorkspaceIsolation, PROTOCOL_VERSION,
};
use skarn_runtime::plane::{
    ExecutionPlane, PlaneApprovalRequest, PlaneCancelRequest, PlaneTurnRequest,
};
use skarn_runtime::sessions::SessionEngine;
use skarn_runtime::{
    AcpPlane, AcpPlaneSpec, CodexAppServerPlane, CodexAppServerSpec, ExternalCliPlane,
    ExternalCliSpec, SkarnRuntime,
};

const FAKE_MODE_ENV: &str = "SKARN_FAKE_PLANE_MODE";

/// Self-reexec entrypoint invoked by the integration tests below.
/// Exits early (immediately returning `Ok`) when run normally by `cargo test`.
#[test]
fn skarn_fake_plane_subprocess_entry() {
    let Ok(mode) = std::env::var(FAKE_MODE_ENV) else {
        return;
    };
    run_fake_subprocess(&mode);
    std::process::exit(0);
}

fn write_json_stdout(val: &Value) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{}", serde_json::to_string(val).unwrap());
    let _ = out.flush();
}

fn read_json_stdin_line() -> Option<Value> {
    let mut line = String::new();
    let stdin = io::stdin();
    loop {
        line.clear();
        let n = stdin.lock().read_line(&mut line).ok()?;
        if n == 0 {
            return None;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            return Some(val);
        }
    }
}

fn canonical_plain_cwd() -> String {
    let cwd = std::env::current_dir().expect("current_dir");
    let resolved = std::fs::canonicalize(&cwd).unwrap_or(cwd);
    skarn_fs::display_path(&resolved)
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn read_all_stdin_bytes() -> Vec<u8> {
    let mut buf = Vec::new();
    io::stdin()
        .lock()
        .read_to_end(&mut buf)
        .expect("read stdin to EOF");
    buf
}

fn run_fake_subprocess(mode: &str) {
    // libtest writes `test <name> ... ` without a trailing newline before entering
    // the test body; emit a newline so every JSON frame starts on column 0.
    {
        let mut out = io::stdout().lock();
        let _ = writeln!(out);
        let _ = out.flush();
    }
    match mode {
        "claude_ok" => {
            let stdin_bytes = read_all_stdin_bytes();
            let stdin_text = String::from_utf8_lossy(&stdin_bytes);
            assert!(
                !std::env::args().any(|a| a.contains('\n') || a.contains("SKARN_STDIN_MARKER")),
                "prompt must not be passed via argv"
            );
            assert!(
                stdin_text.contains("SKARN_STDIN_MARKER"),
                "expected prompt over stdin, got: {stdin_text:?}"
            );
            let cwd = canonical_plain_cwd();
            write_json_stdout(&json!({
                "type": "system",
                "subtype": "init",
                "model": "claude-fake-model"
            }));
            write_json_stdout(&json!({
                "type": "rate_limit_event",
                "rate_limit_info": {
                    "status": "allowed",
                    "unifiedWindows": {
                        "five_hour": { "utilization": 0.30, "resetsAt": 1766920800 },
                        "seven_day": { "utilization": 0.12, "resetsAt": 1767400000 }
                    }
                }
            }));
            write_json_stdout(&json!({
                "type": "stream_event",
                "event": {
                    "type": "content_block_delta",
                    "delta": { "type": "text_delta", "text": "hello from " }
                }
            }));
            write_json_stdout(&json!({
                "type": "stream_event",
                "event": {
                    "type": "content_block_delta",
                    "delta": { "type": "text_delta", "text": format!("fake-claude@{cwd}") }
                }
            }));
            write_json_stdout(&json!({
                "type": "result",
                "subtype": "success",
                "is_error": false,
                "result": format!("hello from fake-claude@{cwd}"),
                "usage": { "input_tokens": 12, "output_tokens": 8 },
                "total_cost_usd": 0.002
            }));
        }
        "claude_echo_stdin" => {
            assert!(
                !std::env::args().any(|a| a.contains('\n')
                    || a.contains('\r')
                    || a.contains("SKARN_STDIN_MARKER")),
                "prompt must not be passed via argv"
            );
            // Emit a frame before draining stdin to exercise concurrent read/write.
            write_json_stdout(&json!({
                "type": "stream_event",
                "event": {
                    "type": "content_block_delta",
                    "delta": { "type": "text_delta", "text": "ready;" }
                }
            }));
            let stdin_bytes = read_all_stdin_bytes();
            let stdin_text = String::from_utf8_lossy(&stdin_bytes);
            let summary = format!(
                "len={};hash={:016x};nl={};meta={}",
                stdin_bytes.len(),
                fnv1a_64(&stdin_bytes),
                stdin_text.contains('\n'),
                stdin_text.contains("& | < > ^ %PATH% !VAR! \"quotes\" 'single'")
            );
            write_json_stdout(&json!({
                "type": "stream_event",
                "event": {
                    "type": "content_block_delta",
                    "delta": { "type": "text_delta", "text": summary }
                }
            }));
            write_json_stdout(&json!({
                "type": "result",
                "subtype": "success",
                "is_error": false,
                "result": format!("ready;{summary}"),
                "usage": { "input_tokens": 1, "output_tokens": 1 },
                "total_cost_usd": 0.0
            }));
        }
        "claude_is_error_on_success" => {
            write_json_stdout(&json!({
                "type": "result",
                "subtype": "success",
                "is_error": true,
                "result": "Not logged in. Please run login."
            }));
        }
        "claude_hang" => {
            write_json_stdout(&json!({
                "type": "stream_event",
                "event": {
                    "type": "content_block_delta",
                    "delta": { "type": "text_delta", "text": "started-sleeping" }
                }
            }));
            std::thread::sleep(Duration::from_secs(30));
        }
        "acp_full" => {
            // 1. initialize
            let init = read_json_stdin_line().expect("acp initialize");
            assert_eq!(init["method"], "initialize");
            assert_eq!(init["params"]["protocolVersion"], 1);
            assert_eq!(init["params"]["clientCapabilities"], json!({}));
            assert_eq!(init["params"]["clientInfo"]["name"], "skarn");
            write_json_stdout(&json!({
                "jsonrpc": "2.0",
                "id": init["id"],
                "result": { "protocolVersion": 1 }
            }));

            // 2. session/new
            let sess = read_json_stdin_line().expect("acp session/new");
            assert_eq!(sess["method"], "session/new");
            let passed_cwd = sess["params"]["cwd"].as_str().expect("cwd string");
            assert!(!passed_cwd.starts_with(r"\\?\"));
            assert_eq!(sess["params"]["mcpServers"], json!([]));
            let expected_cwd = canonical_plain_cwd();
            assert_eq!(passed_cwd, expected_cwd);
            write_json_stdout(&json!({
                "jsonrpc": "2.0",
                "id": sess["id"],
                "result": { "sessionId": "acp-sess-1" }
            }));

            // 3. session/prompt (Turn 1: thought + delta + tool + permission handshake)
            let prompt1 = read_json_stdin_line().expect("acp session/prompt 1");
            assert_eq!(prompt1["method"], "session/prompt");
            assert_eq!(prompt1["params"]["sessionId"], "acp-sess-1");
            let blocks = prompt1["params"]["prompt"]
                .as_array()
                .expect("prompt blocks");
            assert_eq!(blocks.len(), 1);
            assert_eq!(blocks[0]["type"], "text");
            assert_eq!(blocks[0]["text"], "run-acp-turn-1");

            write_json_stdout(&json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "acp-sess-1",
                    "update": { "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "thinking" } }
                }
            }));
            write_json_stdout(&json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "acp-sess-1",
                    "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": format!("acp-cwd={passed_cwd};") } }
                }
            }));
            write_json_stdout(&json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "acp-sess-1",
                    "update": { "sessionUpdate": "tool_call", "toolCallId": "tc-1", "title": "echo", "rawInput": { "msg": "hi" } }
                }
            }));
            write_json_stdout(&json!({
                "jsonrpc": "2.0",
                "method": "session/request_permission",
                "id": 900,
                "params": {
                    "sessionId": "acp-sess-1",
                    "toolCall": { "toolCallId": "tc-1", "title": "Run echo", "kind": "execute", "rawInput": { "cmd": "echo hi" } },
                    "options": [
                        { "optionId": "allow-1", "name": "Allow once", "kind": "allow_once" },
                        { "optionId": "deny-1", "name": "Reject", "kind": "reject_once" }
                    ]
                }
            }));

            let perm_resp = read_json_stdin_line().expect("acp permission response");
            assert_eq!(perm_resp["id"], 900);
            assert_eq!(perm_resp["result"]["outcome"]["outcome"], "selected");
            assert_eq!(perm_resp["result"]["outcome"]["optionId"], "allow-1");

            write_json_stdout(&json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "acp-sess-1",
                    "update": { "sessionUpdate": "tool_call_update", "toolCallId": "tc-1", "status": "completed", "rawOutput": "hi" }
                }
            }));
            write_json_stdout(&json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "acp-sess-1",
                    "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "approved-ok" } }
                }
            }));
            write_json_stdout(&json!({
                "jsonrpc": "2.0",
                "id": prompt1["id"],
                "result": { "stopReason": "end_turn" }
            }));

            // 4. session/prompt (Turn 2: cancel mid-flight via session/cancel)
            let Some(prompt2) = read_json_stdin_line() else {
                return;
            };
            if prompt2["method"] == "session/close" {
                return;
            }
            assert_eq!(prompt2["method"], "session/prompt");
            assert_eq!(prompt2["params"]["sessionId"], "acp-sess-1");
            write_json_stdout(&json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "acp-sess-1",
                    "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "turn2-waiting" } }
                }
            }));
            let cancel_msg = read_json_stdin_line().expect("acp session/cancel");
            assert_eq!(cancel_msg["method"], "session/cancel");
            assert_eq!(cancel_msg["params"]["sessionId"], "acp-sess-1");
            write_json_stdout(&json!({
                "jsonrpc": "2.0",
                "id": prompt2["id"],
                "result": { "stopReason": "cancelled" }
            }));
        }
        "acp_hang_ignore_cancel" => {
            let init = read_json_stdin_line().expect("init");
            write_json_stdout(
                &json!({ "jsonrpc": "2.0", "id": init["id"], "result": { "protocolVersion": 1 } }),
            );
            let sess = read_json_stdin_line().expect("session/new");
            write_json_stdout(
                &json!({ "jsonrpc": "2.0", "id": sess["id"], "result": { "sessionId": "acp-hang" } }),
            );
            let _prompt = read_json_stdin_line().expect("prompt");
            write_json_stdout(&json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "acp-hang",
                    "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "hanging" } }
                }
            }));
            std::thread::sleep(Duration::from_secs(30));
        }
        "acp_launch_hang_init" | "codex_launch_hang_init" => {
            // Read initialize request and block forever so tests can verify mid-handshake Stop.
            let _ = read_json_stdin_line();
            std::thread::sleep(Duration::from_secs(30));
        }
        "codex_init_err" => {
            let init = read_json_stdin_line().expect("codex init");
            write_json_stdout(&json!({
                "jsonrpc": "2.0",
                "id": init["id"],
                "error": { "code": -32000, "message": "Authentication required" }
            }));
        }
        "acp_auth_err" => {
            let init = read_json_stdin_line().expect("init");
            write_json_stdout(
                &json!({ "jsonrpc": "2.0", "id": init["id"], "result": { "protocolVersion": 1 } }),
            );
            let sess = read_json_stdin_line().expect("session/new");
            write_json_stdout(&json!({
                "jsonrpc": "2.0",
                "id": sess["id"],
                "error": { "code": -32000, "message": "Authentication required" }
            }));
        }
        "codex_full" => {
            // 1. initialize -> initialized notification
            let init = read_json_stdin_line().expect("codex initialize");
            assert_eq!(init["method"], "initialize");
            write_json_stdout(&json!({
                "id": init["id"],
                "result": { "userAgent": "codex-fake/0.1" }
            }));
            let initialized = read_json_stdin_line().expect("codex initialized");
            assert_eq!(initialized["method"], "initialized");

            // 2. Consume optional non-blocking `account/rateLimits/read` before `thread/start`.
            let mut thread_req = read_json_stdin_line().expect("codex thread/start");
            if thread_req["method"] == "account/rateLimits/read" {
                write_json_stdout(&json!({
                    "id": thread_req["id"],
                    "result": {
                        "rateLimits": {
                            "primary": { "windowDurationMins": 300, "usedPercent": 20.0, "resetsAt": 1766920800 },
                            "secondary": { "windowDurationMins": 10080, "usedPercent": 10.0, "resetsAt": 1767400000 },
                            "planType": "plus"
                        }
                    }
                }));
                thread_req = read_json_stdin_line().expect("codex thread/start after rateLimits");
            }
            assert_eq!(thread_req["method"], "thread/start");
            let passed_cwd = thread_req["params"]["cwd"].as_str().expect("cwd");
            assert!(!passed_cwd.starts_with(r"\\?\"));
            assert_eq!(passed_cwd, canonical_plain_cwd());
            write_json_stdout(&json!({
                "id": thread_req["id"],
                "result": { "thread": { "id": "thr-1" } }
            }));

            // 3. turn/start -> delta -> tool -> approval -> completed
            let turn1 = read_json_stdin_line().expect("codex turn/start 1");
            assert_eq!(turn1["method"], "turn/start");
            assert_eq!(turn1["params"]["threadId"], "thr-1");
            write_json_stdout(&json!({
                "id": turn1["id"],
                "result": { "turn": { "id": "turn-1" } }
            }));
            write_json_stdout(&json!({
                "method": "item/started",
                "params": { "item": { "id": "cmd-1", "type": "commandExecution", "command": "git status" } }
            }));
            write_json_stdout(&json!({
                "method": "item/agentMessage/delta",
                "params": { "itemId": "msg-1", "delta": format!("codex-cwd={passed_cwd};") }
            }));
            write_json_stdout(&json!({
                "id": 77,
                "method": "item/commandExecution/requestApproval",
                "params": { "threadId": "thr-1", "turnId": "turn-1", "command": "git status", "reason": "Check tree" }
            }));
            let approval = read_json_stdin_line().expect("codex approval response");
            assert_eq!(approval["id"], 77);
            assert_eq!(approval["result"]["decision"], "accept");
            write_json_stdout(&json!({
                "method": "item/completed",
                "params": { "item": { "id": "cmd-1", "type": "commandExecution", "status": "completed", "exitCode": 0, "aggregatedOutput": "clean" } }
            }));
            write_json_stdout(&json!({
                "method": "item/agentMessage/delta",
                "params": { "itemId": "msg-1", "delta": "codex-approved" }
            }));
            write_json_stdout(&json!({
                "method": "account/rateLimits/updated",
                "params": {
                    "rateLimits": {
                        "primary": { "windowDurationMins": 10080, "usedPercent": 86.0, "resetsAt": 1767400000 },
                        "secondary": null,
                        "planType": "plus"
                    }
                }
            }));
            write_json_stdout(&json!({
                "method": "turn/completed",
                "params": { "turn": { "id": "turn-1", "status": "completed" } }
            }));

            // 4. Turn 2: turn/interrupt cancellation
            let Some(turn2) = read_json_stdin_line() else {
                return;
            };
            assert_eq!(turn2["method"], "turn/start");
            write_json_stdout(&json!({
                "id": turn2["id"],
                "result": { "turn": { "id": "turn-2" } }
            }));
            write_json_stdout(&json!({
                "method": "item/agentMessage/delta",
                "params": { "itemId": "msg-2", "delta": "codex-turn2-waiting" }
            }));
            let interrupt = read_json_stdin_line().expect("codex turn/interrupt");
            assert_eq!(interrupt["method"], "turn/interrupt");
            assert_eq!(interrupt["params"]["threadId"], "thr-1");
            assert_eq!(interrupt["params"]["turnId"], "turn-2");
            write_json_stdout(&json!({
                "id": interrupt["id"],
                "result": {}
            }));
            write_json_stdout(&json!({
                "method": "turn/completed",
                "params": { "turn": { "id": "turn-2", "status": "interrupted" } }
            }));
        }
        "updater_fake_agy_acp" => {
            let close_marker = std::env::var("SKARN_FAKE_CLOSE_MARKER").ok();
            let mut initialized = false;
            let mut session_open = false;
            while let Some(frame) = read_json_stdin_line() {
                let id = frame.get("id").cloned();
                let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
                match method {
                    "initialize" => {
                        initialized = true;
                        if let Some(id) = id {
                            write_json_stdout(&json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "protocolVersion": 1,
                                    "agentCapabilities": {}
                                }
                            }));
                        }
                    }
                    "session/new" => {
                        assert!(initialized);
                        session_open = true;
                        if let Some(id) = id {
                            write_json_stdout(&json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "sessionId": "acp-upd-sess-1" }
                            }));
                        }
                    }
                    "session/prompt" => {
                        assert!(session_open);
                        write_json_stdout(&json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": "acp-upd-sess-1",
                                "update": {
                                    "sessionUpdate": "agent_message_chunk",
                                    "content": { "type": "text", "text": "idle-ready" }
                                }
                            }
                        }));
                        if let Some(id) = id {
                            write_json_stdout(&json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "stopReason": "end_turn" }
                            }));
                        }
                    }
                    "session/close" => {
                        if let Some(ref marker) = close_marker {
                            let _ = std::fs::write(marker, "closed");
                        }
                        if let Some(id) = id {
                            write_json_stdout(&json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {}
                            }));
                        }
                        break;
                    }
                    _ => {}
                }
            }
            if let Some(ref marker) = close_marker {
                if !Path::new(marker).exists() {
                    let _ = std::fs::write(marker, "eof");
                }
            }
        }
        "updater_fake_claude_hang" => {
            if let Ok(marker) = std::env::var("SKARN_FAKE_UPDATE_MARKER") {
                let _ = std::fs::write(marker, "started");
            }
            std::thread::sleep(Duration::from_secs(30));
        }
        other => panic!("unknown fake plane mode: {other}"),
    }
}

fn fake_entry_args() -> Vec<String> {
    vec![
        "--exact".to_owned(),
        "skarn_fake_plane_subprocess_entry".to_owned(),
        "--nocapture".to_owned(),
        "--test-threads=1".to_owned(),
    ]
}

fn init_git_repo_with_commit(dir: &Path) {
    let mut init_opts = git2::RepositoryInitOptions::new();
    init_opts.initial_head("main").expect("initial_head");
    let raw = git2::Repository::init_opts(dir, &init_opts).expect("init repo");
    let mut cfg = raw.config().expect("cfg");
    cfg.set_str("user.name", "Skarn Test").expect("user.name");
    cfg.set_str("user.email", "skarn-test@example.com")
        .expect("user.email");
    drop(cfg);
    std::fs::write(dir.join("hello.txt"), "base\n").expect("write hello");
    let mut index = raw.index().expect("index");
    index.add_path(Path::new("hello.txt")).expect("add");
    index.write().expect("write index");
    let tree_id = index.write_tree().expect("write tree");
    let tree = raw.find_tree(tree_id).expect("find tree");
    let sig = raw.signature().expect("sig");
    raw.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
        .expect("commit");
}

fn setup_worktree_runtime() -> (
    tempfile::TempDir,
    SkarnRuntime,
    WorkspaceId,
    SessionId,
    PathBuf,
) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_dir = tmp.path().join("repo");
    let app_data_dir = tmp.path().join("app-data");
    std::fs::create_dir_all(&repo_dir).expect("mkdir repo");
    std::fs::create_dir_all(&app_data_dir).expect("mkdir app_data");
    init_git_repo_with_commit(&repo_dir);

    let runtime =
        SkarnRuntime::from_settings_path_without_keyring(app_data_dir.join("settings.json"));
    let open_env = RequestEnvelope {
        protocol_version: PROTOCOL_VERSION,
        workspace_id: Some(WorkspaceId::new("no-workspace").unwrap()),
        core_instance_id: Some(runtime.event_log().core_instance_id()),
        request_id: RequestId::new("cmd-open-repo").unwrap(),
        session_id: None,
        payload: FrontendCommand::OpenFolderAt {
            root: repo_dir.to_string_lossy().into_owned(),
        },
    };
    runtime.dispatch_result(open_env).expect("open repo");

    let ws_id = runtime.bootstrap().workspace.id;
    let create_env = RequestEnvelope {
        protocol_version: PROTOCOL_VERSION,
        workspace_id: Some(ws_id.clone()),
        core_instance_id: Some(runtime.event_log().core_instance_id()),
        request_id: RequestId::new("cmd-create-wt").unwrap(),
        session_id: None,
        payload: FrontendCommand::CreateSession {
            isolation: WorkspaceIsolation::Worktree,
            base_ref: None,
            plane_id: None,
            model_id: None,
            reasoning_effort: None,
        },
    };
    let session_id = match runtime
        .dispatch_result(create_env)
        .expect("create worktree")
    {
        skarn_protocol::CommandResultDto::NewSession(res) => res.session_id,
        other => panic!("unexpected result: {other:?}"),
    };
    let wt_str = runtime
        .agents_snapshot()
        .sessions
        .iter()
        .find(|s| s.session_id == session_id)
        .and_then(|s| s.worktree_path.clone())
        .expect("worktree path");
    let wt_root = PathBuf::from(wt_str);
    let wt_canon = skarn_fs::strip_verbatim_path(&std::fs::canonicalize(&wt_root).unwrap());
    let repo_canon = skarn_fs::strip_verbatim_path(&std::fs::canonicalize(&repo_dir).unwrap());
    assert_ne!(wt_canon, repo_canon);
    (tmp, runtime, ws_id, session_id, wt_canon)
}

fn send_agent_cmd(
    runtime: &SkarnRuntime,
    ws_id: &WorkspaceId,
    session_id: &SessionId,
    req_id: &str,
    prompt: &str,
) {
    let env = RequestEnvelope {
        protocol_version: PROTOCOL_VERSION,
        workspace_id: Some(ws_id.clone()),
        core_instance_id: Some(runtime.event_log().core_instance_id()),
        request_id: RequestId::new(format!("cmd-{req_id}")).unwrap(),
        session_id: Some(session_id.clone()),
        payload: FrontendCommand::SendAgent {
            request_id: RequestId::new(req_id).unwrap(),
            request: AgentRequestDto {
                session_id: session_id.clone(),
                prompt: prompt.to_owned(),
                model_id: None,
                mode: AgentModeDto::Review,
                reasoning_effort: None,
                system_instructions: None,
                temperature: None,
                editor_context: None,
                attachments: Vec::new(),
                context_mentions: Vec::new(),
            },
        },
    };
    runtime.dispatch_result(env).expect("send agent");
}

fn stop_cmd(runtime: &SkarnRuntime, ws_id: &WorkspaceId, session_id: &SessionId, req_id: &str) {
    let env = RequestEnvelope {
        protocol_version: PROTOCOL_VERSION,
        workspace_id: Some(ws_id.clone()),
        core_instance_id: Some(runtime.event_log().core_instance_id()),
        request_id: RequestId::new(format!("stop-{req_id}")).unwrap(),
        session_id: Some(session_id.clone()),
        payload: FrontendCommand::StopChat {
            request_id: RequestId::new(req_id).unwrap(),
        },
    };
    runtime.dispatch_result(env).expect("stop chat");
}

fn approve_cmd(
    runtime: &SkarnRuntime,
    ws_id: &WorkspaceId,
    session_id: &SessionId,
    req_id: &str,
    approval_id: &ApprovalId,
    decision: DecisionDto,
) {
    let env = RequestEnvelope {
        protocol_version: PROTOCOL_VERSION,
        workspace_id: Some(ws_id.clone()),
        core_instance_id: Some(runtime.event_log().core_instance_id()),
        request_id: RequestId::new(format!("app-{}-{}", req_id, approval_id.as_str())).unwrap(),
        session_id: Some(session_id.clone()),
        payload: FrontendCommand::AgentDecision {
            request_id: RequestId::new(req_id).unwrap(),
            approval_id: approval_id.clone(),
            decision,
            resolution: None,
        },
    };
    runtime.dispatch_result(env).expect("approve");
}

fn set_plane_cmd(
    runtime: &SkarnRuntime,
    ws_id: &WorkspaceId,
    session_id: &SessionId,
    plane_id: PlaneId,
    cmd_id: &str,
) -> Result<(), ProtocolErrorDto> {
    let env = RequestEnvelope {
        protocol_version: PROTOCOL_VERSION,
        workspace_id: Some(ws_id.clone()),
        core_instance_id: Some(runtime.event_log().core_instance_id()),
        request_id: RequestId::new(cmd_id).unwrap(),
        session_id: Some(session_id.clone()),
        payload: FrontendCommand::SetSessionPlane {
            session_id: session_id.clone(),
            plane_id,
        },
    };
    runtime.dispatch_result(env).map(|_| ())
}

#[test]
fn claude_agent_ndjson_streams_in_worktree_and_handles_is_error_on_success() {
    let (_tmp, runtime, ws_id, session_id, wt_root) = setup_worktree_runtime();
    let exe = std::env::current_exe().unwrap();

    let mut ok_spec = ExternalCliSpec::claude_agent();
    ok_spec.fixed_executable = Some(exe.clone());
    ok_spec.fixed_env = vec![(FAKE_MODE_ENV.into(), "claude_ok".into())];
    ok_spec.build_args = Arc::new(|_| fake_entry_args());
    runtime
        .sessions()
        .planes()
        .register(Arc::new(ExternalCliPlane::new(ok_spec)));

    set_plane_cmd(
        &runtime,
        &ws_id,
        &session_id,
        PlaneId::claude_agent_cli(),
        "set-claude-1",
    )
    .expect("set claude plane");

    let mut rx = runtime.subscribe();
    send_agent_cmd(
        &runtime,
        &ws_id,
        &session_id,
        "req-claude-1",
        "SKARN_STDIN_MARKER\nline2 & | < > ^ %PATH% \"quoted\"",
    );

    let (text, done) = skarn_runtime::async_rt::block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut text = String::new();
            while let Ok(ev) = rx.recv().await {
                if let Some(env) = ev.envelope() {
                    if env.session_id.as_ref() != Some(&session_id) {
                        continue;
                    }
                    match &env.payload {
                        FrontendEvent::ChatDelta(d) if d.request_id.as_str() == "req-claude-1" => {
                            text.push_str(&d.text);
                        }
                        FrontendEvent::AgentTurnDone(d)
                            if d.request_id.as_str() == "req-claude-1" =>
                        {
                            return (text, d.clone());
                        }
                        _ => {}
                    }
                }
            }
            panic!("channel closed before AgentTurnDone");
        })
        .await
        .expect("claude ok timed out")
    });
    assert!(done.completed);
    assert!(done.error.is_none());
    assert_eq!(done.model_id.as_deref(), Some("claude-fake-model"));
    assert_eq!(done.total_tokens, 20);
    assert_eq!(
        text,
        format!("hello from fake-claude@{}", wt_root.display())
    );

    // Now prove `is_error: true` on `subtype: "success"` fails cleanly with auth guidance.
    let mut err_spec = ExternalCliSpec::claude_agent();
    err_spec.fixed_executable = Some(exe);
    err_spec.fixed_env = vec![(FAKE_MODE_ENV.into(), "claude_is_error_on_success".into())];
    err_spec.build_args = Arc::new(|_| fake_entry_args());
    runtime
        .sessions()
        .planes()
        .register(Arc::new(ExternalCliPlane::new(err_spec)));

    let mut rx2 = runtime.subscribe();
    send_agent_cmd(&runtime, &ws_id, &session_id, "req-claude-err", "hi");
    let err_done = skarn_runtime::async_rt::block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Ok(ev) = rx2.recv().await {
                if let Some(env) = ev.envelope() {
                    if let FrontendEvent::AgentTurnDone(d) = &env.payload {
                        if d.request_id.as_str() == "req-claude-err" {
                            return d.clone();
                        }
                    }
                }
            }
            panic!("channel closed before AgentTurnDone");
        })
        .await
        .expect("claude err timed out")
    });
    assert!(!err_done.completed);
    let err = err_done.error.expect("error expected on is_error=true");
    assert!(err.is_auth_error);
    assert!(err.message.contains("claude auth login"));
}

#[test]
fn claude_agent_handles_large_multiline_prompt_over_stdin_without_deadlock() {
    let (_tmp, runtime, ws_id, session_id, _wt_root) = setup_worktree_runtime();
    let exe = std::env::current_exe().unwrap();

    let mut spec = ExternalCliSpec::claude_agent();
    spec.fixed_executable = Some(exe);
    spec.fixed_env = vec![(FAKE_MODE_ENV.into(), "claude_echo_stdin".into())];
    spec.build_args = Arc::new(|_| fake_entry_args());
    runtime
        .sessions()
        .planes()
        .register(Arc::new(ExternalCliPlane::new(spec)));
    set_plane_cmd(
        &runtime,
        &ws_id,
        &session_id,
        PlaneId::claude_agent_cli(),
        "set-claude-large",
    )
    .expect("set claude plane");

    // >64 KiB payload (exceeds both Windows' ~32 KiB argv cap and typical 64 KiB OS pipe buffers).
    let header = "SKARN_STDIN_MARKER\n& | < > ^ %PATH% !VAR! \"quotes\" 'single'\r\n";
    let mut prompt = String::with_capacity(96 * 1024 + header.len() + 64);
    prompt.push_str(header);
    while prompt.len() < 96 * 1024 {
        prompt.push_str("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde\n");
    }
    prompt.push_str("END_MARKER");
    let expected = format!(
        "ready;len={};hash={:016x};nl=true;meta=true",
        prompt.len(),
        fnv1a_64(prompt.as_bytes())
    );

    let mut rx = runtime.subscribe();
    send_agent_cmd(&runtime, &ws_id, &session_id, "req-claude-large", &prompt);
    let (text, done) = skarn_runtime::async_rt::block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut text = String::new();
            while let Ok(ev) = rx.recv().await {
                if let Some(env) = ev.envelope() {
                    match &env.payload {
                        FrontendEvent::ChatDelta(d)
                            if d.request_id.as_str() == "req-claude-large" =>
                        {
                            text.push_str(&d.text);
                        }
                        FrontendEvent::AgentTurnDone(d)
                            if d.request_id.as_str() == "req-claude-large" =>
                        {
                            return (text, d.clone());
                        }
                        _ => {}
                    }
                }
            }
            panic!("channel closed before AgentTurnDone");
        })
        .await
        .expect("large stdin prompt timed out (possible deadlock)")
    });
    assert!(done.completed, "turn failed: {:?}", done.error);
    assert!(done.error.is_none());
    assert_eq!(text, expected);
}

#[cfg(windows)]
#[test]
fn claude_agent_windows_cmd_shim_handles_multiline_prompt_over_stdin() {
    let (tmp, runtime, ws_id, session_id, _wt_root) = setup_worktree_runtime();
    let exe = std::env::current_exe().unwrap();
    let shim_path = tmp.path().join("fake-claude.cmd");
    let shim_body = format!(
        "@echo off\r\n\"{}\" --exact skarn_fake_plane_subprocess_entry --nocapture --test-threads=1\r\n",
        exe.display()
    );
    std::fs::write(&shim_path, shim_body).expect("write fake .cmd shim");
    if skarn_runtime::cli_process::validate_batch_shim_path(&shim_path).is_err() {
        return;
    }

    // Keep ExternalCliSpec::claude_agent()'s real `build_args` so the fixed flags
    // traverse `build_windows_batch_cmdline` / `escape_windows_cmd_arg` unmodified.
    let mut spec = ExternalCliSpec::claude_agent();
    spec.fixed_executable = Some(shim_path);
    spec.fixed_env = vec![(FAKE_MODE_ENV.into(), "claude_echo_stdin".into())];
    runtime
        .sessions()
        .planes()
        .register(Arc::new(ExternalCliPlane::new(spec)));
    set_plane_cmd(
        &runtime,
        &ws_id,
        &session_id,
        PlaneId::claude_agent_cli(),
        "set-claude-shim",
    )
    .expect("set claude shim plane");

    let prompt = "SKARN_STDIN_MARKER\nline two\r\n& | < > ^ %PATH% !VAR! \"quotes\" 'single'\n";
    let expected = format!(
        "ready;len={};hash={:016x};nl=true;meta=true",
        prompt.len(),
        fnv1a_64(prompt.as_bytes())
    );

    let mut rx = runtime.subscribe();
    send_agent_cmd(&runtime, &ws_id, &session_id, "req-claude-shim", prompt);
    let (text, done) = skarn_runtime::async_rt::block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut text = String::new();
            while let Ok(ev) = rx.recv().await {
                if let Some(env) = ev.envelope() {
                    match &env.payload {
                        FrontendEvent::ChatDelta(d)
                            if d.request_id.as_str() == "req-claude-shim" =>
                        {
                            text.push_str(&d.text);
                        }
                        FrontendEvent::AgentTurnDone(d)
                            if d.request_id.as_str() == "req-claude-shim" =>
                        {
                            return (text, d.clone());
                        }
                        _ => {}
                    }
                }
            }
            panic!("channel closed before AgentTurnDone");
        })
        .await
        .expect("windows cmd shim stdin prompt timed out")
    });
    assert!(done.completed, "shim turn failed: {:?}", done.error);
    assert!(done.error.is_none());
    assert_eq!(text, expected);
}

#[test]
fn claude_agent_cancel_turn_kills_sleeping_subprocess_cleanly() {
    let (_tmp, runtime, ws_id, session_id, _wt_root) = setup_worktree_runtime();
    let exe = std::env::current_exe().unwrap();

    let mut hang_spec = ExternalCliSpec::claude_agent();
    hang_spec.fixed_executable = Some(exe);
    hang_spec.fixed_env = vec![(FAKE_MODE_ENV.into(), "claude_hang".into())];
    hang_spec.build_args = Arc::new(|_| fake_entry_args());
    runtime
        .sessions()
        .planes()
        .register(Arc::new(ExternalCliPlane::new(hang_spec)));
    set_plane_cmd(
        &runtime,
        &ws_id,
        &session_id,
        PlaneId::claude_agent_cli(),
        "set-claude-hang",
    )
    .expect("set plane");

    let mut rx = runtime.subscribe();
    let started = Instant::now();
    send_agent_cmd(&runtime, &ws_id, &session_id, "req-claude-hang", "sleep");

    let done = skarn_runtime::async_rt::block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut stopped = false;
            while let Ok(ev) = rx.recv().await {
                if let Some(env) = ev.envelope() {
                    match &env.payload {
                        FrontendEvent::ChatDelta(d)
                            if d.request_id.as_str() == "req-claude-hang"
                                && d.text == "started-sleeping"
                                && !stopped =>
                        {
                            stopped = true;
                            stop_cmd(&runtime, &ws_id, &session_id, "req-claude-hang");
                        }
                        FrontendEvent::AgentTurnDone(d)
                            if d.request_id.as_str() == "req-claude-hang" =>
                        {
                            return d.clone();
                        }
                        _ => {}
                    }
                }
            }
            panic!("channel closed");
        })
        .await
        .expect("cancel timed out")
    });
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(!done.completed);
    assert!(done.error.is_none());
    assert_eq!(done.end_message, "Stopped by user");
}

#[test]
fn acp_plane_round_trip_worktree_permission_cancel_and_hang_escalation() {
    let (_tmp, runtime, ws_id, session_id, wt_root) = setup_worktree_runtime();
    let exe = std::env::current_exe().unwrap();

    let mut spec = AcpPlaneSpec::antigravity();
    spec.fixed_executable = Some((exe.clone(), fake_entry_args()));
    spec.fixed_env = vec![(FAKE_MODE_ENV.into(), "acp_full".into())];
    runtime
        .sessions()
        .planes()
        .register(Arc::new(AcpPlane::new(spec)));

    set_plane_cmd(
        &runtime,
        &ws_id,
        &session_id,
        PlaneId::antigravity_acp(),
        "set-agy-1",
    )
    .expect("set agy plane");

    // Turn 1: full round-trip + permission handshake
    let mut rx = runtime.subscribe();
    send_agent_cmd(&runtime, &ws_id, &session_id, "req-acp-1", "run-acp-turn-1");
    let (text, saw_tool, saw_result, approved_once, done1) =
        skarn_runtime::async_rt::block_on(async {
            tokio::time::timeout(Duration::from_secs(10), async {
                let mut text = String::new();
                let mut saw_tool = false;
                let mut saw_result = false;
                let mut approved_once = false;
                while let Ok(ev) = rx.recv().await {
                    if let Some(env) = ev.envelope() {
                        match &env.payload {
                            FrontendEvent::ChatDelta(d) if d.request_id.as_str() == "req-acp-1" => {
                                text.push_str(&d.text);
                            }
                            FrontendEvent::ToolCallStarted(t)
                                if t.request_id.as_str() == "req-acp-1" && t.call_id == "tc-1" =>
                            {
                                saw_tool = true;
                            }
                            FrontendEvent::ToolResult(r)
                                if r.request_id.as_str() == "req-acp-1" && r.call_id == "tc-1" =>
                            {
                                saw_result = true;
                            }
                            FrontendEvent::ApprovalNeeded(a)
                                if a.request_id.as_str() == "req-acp-1" && !approved_once =>
                            {
                                approved_once = true;
                                approve_cmd(
                                    &runtime,
                                    &ws_id,
                                    &session_id,
                                    "req-acp-1",
                                    &a.approval_id,
                                    DecisionDto::Approve,
                                );
                            }
                            FrontendEvent::AgentTurnDone(d)
                                if d.request_id.as_str() == "req-acp-1" =>
                            {
                                return (text, saw_tool, saw_result, approved_once, d.clone());
                            }
                            _ => {}
                        }
                    }
                }
                panic!("channel closed");
            })
            .await
            .expect("acp turn 1 timed out")
        });
    assert!(done1.completed);
    assert!(done1.error.is_none());
    assert!(saw_tool && saw_result && approved_once);
    assert_eq!(done1.approved, 1);
    assert_eq!(text, format!("acp-cwd={};approved-ok", wt_root.display()));

    // Turn 2: reuses live ACP session and cancels cleanly via `session/cancel`.
    let mut rx2 = runtime.subscribe();
    send_agent_cmd(&runtime, &ws_id, &session_id, "req-acp-2", "run-acp-turn-2");
    let done2 = skarn_runtime::async_rt::block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut sent_cancel = false;
            while let Ok(ev) = rx2.recv().await {
                if let Some(env) = ev.envelope() {
                    match &env.payload {
                        FrontendEvent::ChatDelta(d)
                            if d.request_id.as_str() == "req-acp-2"
                                && d.text == "turn2-waiting"
                                && !sent_cancel =>
                        {
                            sent_cancel = true;
                            stop_cmd(&runtime, &ws_id, &session_id, "req-acp-2");
                        }
                        FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-acp-2" => {
                            return d.clone();
                        }
                        _ => {}
                    }
                }
            }
            panic!("channel closed");
        })
        .await
        .expect("acp cancel timed out")
    });
    assert!(!done2.completed);
    assert!(done2.error.is_none());
    assert_eq!(done2.end_message, "Stopped by user");

    // Hung ACP server ignoring `session/cancel` must escalate to process-tree kill.
    let mut hang_spec = AcpPlaneSpec::custom(
        PlaneId::new("acp_hang_test").unwrap(),
        "Hung ACP",
        "ignored",
        Vec::new(),
        "n/a",
    );
    hang_spec.fixed_executable = Some((exe, fake_entry_args()));
    hang_spec.fixed_env = vec![(FAKE_MODE_ENV.into(), "acp_hang_ignore_cancel".into())];
    runtime
        .sessions()
        .planes()
        .register(Arc::new(AcpPlane::new(hang_spec)));
    set_plane_cmd(
        &runtime,
        &ws_id,
        &session_id,
        PlaneId::new("acp_hang_test").unwrap(),
        "set-acp-hang",
    )
    .expect("set hang plane");

    let mut rx3 = runtime.subscribe();
    let started = Instant::now();
    send_agent_cmd(&runtime, &ws_id, &session_id, "req-acp-hang", "hang");
    let done3 = skarn_runtime::async_rt::block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut sent_cancel = false;
            while let Ok(ev) = rx3.recv().await {
                if let Some(env) = ev.envelope() {
                    match &env.payload {
                        FrontendEvent::ChatDelta(d)
                            if d.request_id.as_str() == "req-acp-hang"
                                && d.text == "hanging"
                                && !sent_cancel =>
                        {
                            sent_cancel = true;
                            stop_cmd(&runtime, &ws_id, &session_id, "req-acp-hang");
                        }
                        FrontendEvent::AgentTurnDone(d)
                            if d.request_id.as_str() == "req-acp-hang" =>
                        {
                            return d.clone();
                        }
                        _ => {}
                    }
                }
            }
            panic!("channel closed");
        })
        .await
        .expect("acp hang escalation timed out")
    });
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(!done3.completed);
    assert!(done3.error.is_none());
}

#[test]
fn acp_auth_required_minus_32000_surfaces_agy_login_guidance() {
    let (_tmp, runtime, ws_id, session_id, _wt_root) = setup_worktree_runtime();
    let exe = std::env::current_exe().unwrap();

    let mut spec = AcpPlaneSpec::antigravity();
    spec.fixed_executable = Some((exe, fake_entry_args()));
    spec.fixed_env = vec![(FAKE_MODE_ENV.into(), "acp_auth_err".into())];
    runtime
        .sessions()
        .planes()
        .register(Arc::new(AcpPlane::new(spec)));
    set_plane_cmd(
        &runtime,
        &ws_id,
        &session_id,
        PlaneId::antigravity_acp(),
        "set-agy-auth",
    )
    .expect("set agy auth plane");

    let mut rx = runtime.subscribe();
    send_agent_cmd(&runtime, &ws_id, &session_id, "req-acp-auth", "hello");
    let done = skarn_runtime::async_rt::block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Ok(ev) = rx.recv().await {
                if let Some(env) = ev.envelope() {
                    if let FrontendEvent::AgentTurnDone(d) = &env.payload {
                        if d.request_id.as_str() == "req-acp-auth" {
                            return d.clone();
                        }
                    }
                }
            }
            panic!("channel closed");
        })
        .await
        .expect("acp auth err timed out")
    });
    assert!(!done.completed);
    let err = done.error.expect("expected auth error");
    assert!(err.is_auth_error);
    assert!(!err.retryable);
    assert!(err.message.contains("agy acp --login"));
}

#[test]
fn codex_app_server_round_trip_worktree_approval_and_interrupt() {
    let (_tmp, runtime, ws_id, session_id, wt_root) = setup_worktree_runtime();
    let exe = std::env::current_exe().unwrap();

    let mut spec = CodexAppServerSpec::codex();
    spec.fixed_executable = Some(exe);
    spec.base_args = fake_entry_args();
    spec.fixed_env = vec![(FAKE_MODE_ENV.into(), "codex_full".into())];
    runtime
        .sessions()
        .planes()
        .register(Arc::new(CodexAppServerPlane::new(spec)));
    set_plane_cmd(
        &runtime,
        &ws_id,
        &session_id,
        PlaneId::codex_app_server(),
        "set-codex-1",
    )
    .expect("set codex plane");

    let mut rx = runtime.subscribe();
    send_agent_cmd(&runtime, &ws_id, &session_id, "req-codex-1", "hi");
    let (text, saw_tool, saw_result, approved_once, done1) =
        skarn_runtime::async_rt::block_on(async {
            tokio::time::timeout(Duration::from_secs(10), async {
                let mut text = String::new();
                let mut saw_tool = false;
                let mut saw_result = false;
                let mut approved_once = false;
                while let Ok(ev) = rx.recv().await {
                    if let Some(env) = ev.envelope() {
                        match &env.payload {
                            FrontendEvent::ChatDelta(d)
                                if d.request_id.as_str() == "req-codex-1" =>
                            {
                                text.push_str(&d.text);
                            }
                            FrontendEvent::ToolCallStarted(t)
                                if t.request_id.as_str() == "req-codex-1"
                                    && t.call_id == "cmd-1" =>
                            {
                                saw_tool = true;
                            }
                            FrontendEvent::ToolResult(r)
                                if r.request_id.as_str() == "req-codex-1"
                                    && r.call_id == "cmd-1" =>
                            {
                                saw_result = true;
                            }
                            FrontendEvent::ApprovalNeeded(a)
                                if a.request_id.as_str() == "req-codex-1" && !approved_once =>
                            {
                                approved_once = true;
                                approve_cmd(
                                    &runtime,
                                    &ws_id,
                                    &session_id,
                                    "req-codex-1",
                                    &a.approval_id,
                                    DecisionDto::Approve,
                                );
                            }
                            FrontendEvent::AgentTurnDone(d)
                                if d.request_id.as_str() == "req-codex-1" =>
                            {
                                return (text, saw_tool, saw_result, approved_once, d.clone());
                            }
                            _ => {}
                        }
                    }
                }
                panic!("channel closed");
            })
            .await
            .expect("codex turn 1 timed out")
        });
    assert!(done1.completed);
    assert!(done1.error.is_none());
    assert!(saw_tool && saw_result && approved_once);
    assert_eq!(done1.approved, 1);
    assert_eq!(
        text,
        format!("codex-cwd={};\n\ncodex-approved", wt_root.display())
    );
    // Passive `account/rateLimits/updated` notification updated Codex usage snapshot.
    let codex_usage = runtime.plane_usage(&PlaneId::codex_app_server());
    assert_eq!(
        codex_usage.status,
        skarn_protocol::PlaneUsageStatus::Available
    );
    assert_eq!(codex_usage.plan_label.as_deref(), Some("plus"));
    assert_eq!(codex_usage.groups[0].windows.len(), 1);
    assert_eq!(
        codex_usage.groups[0].windows[0].kind,
        skarn_protocol::UsageWindowKind::Weekly
    );
    assert!((codex_usage.groups[0].windows[0].remaining_percent - 14.0).abs() < 0.01);

    // Turn 2: `turn/interrupt` cancel handshake.
    let mut rx2 = runtime.subscribe();
    send_agent_cmd(&runtime, &ws_id, &session_id, "req-codex-2", "cancel-me");
    let done2 = skarn_runtime::async_rt::block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut sent_cancel = false;
            while let Ok(ev) = rx2.recv().await {
                if let Some(env) = ev.envelope() {
                    match &env.payload {
                        FrontendEvent::ChatDelta(d)
                            if d.request_id.as_str() == "req-codex-2"
                                && d.text == "codex-turn2-waiting"
                                && !sent_cancel =>
                        {
                            sent_cancel = true;
                            stop_cmd(&runtime, &ws_id, &session_id, "req-codex-2");
                        }
                        FrontendEvent::AgentTurnDone(d)
                            if d.request_id.as_str() == "req-codex-2" =>
                        {
                            return d.clone();
                        }
                        _ => {}
                    }
                }
            }
            panic!("channel closed");
        })
        .await
        .expect("codex cancel timed out")
    });
    assert!(!done2.completed);
    assert!(done2.error.is_none());
    assert_eq!(done2.end_message, "Stopped by user");
}

struct UnavailableTestPlane;

impl ExecutionPlane for UnavailableTestPlane {
    fn descriptor(&self) -> PlaneDescriptor {
        PlaneDescriptor {
            id: PlaneId::new("test_unavailable").unwrap(),
            kind: PlaneKind::CustomAcp,
            display_name: "Test Unavailable".into(),
            capabilities: PlaneCapabilities::default(),
            available: false,
            resolved_path: None,
            auth_state: skarn_protocol::PlaneAuthState::NotInstalled,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        }
    }

    fn start_turn(
        &self,
        _engine: &Arc<SessionEngine>,
        _request: PlaneTurnRequest,
    ) -> Result<(), ProtocolErrorDto> {
        panic!("unavailable plane must never start");
    }

    fn cancel_turn(
        &self,
        _engine: &SessionEngine,
        _request: PlaneCancelRequest,
    ) -> Result<(), ProtocolErrorDto> {
        Ok(())
    }

    fn respond_approval(
        &self,
        _engine: &SessionEngine,
        _request: PlaneApprovalRequest,
    ) -> Result<(), ProtocolErrorDto> {
        Ok(())
    }
}

#[test]
fn set_session_plane_persists_rejects_midstream_and_rejects_unavailable() {
    let (tmp, runtime, ws_id, session_id, _wt_root) = setup_worktree_runtime();
    let exe = std::env::current_exe().unwrap();

    // Unavailable and unregistered planes are rejected without mutating state.
    runtime
        .sessions()
        .planes()
        .register(Arc::new(UnavailableTestPlane));
    let unavail_err = set_plane_cmd(
        &runtime,
        &ws_id,
        &session_id,
        PlaneId::new("test_unavailable").unwrap(),
        "set-unavail",
    )
    .expect_err("unavailable plane must be rejected");
    assert_eq!(unavail_err.code, "execution_plane_unavailable");

    let missing_err = set_plane_cmd(
        &runtime,
        &ws_id,
        &session_id,
        PlaneId::new("nonexistent_plane").unwrap(),
        "set-missing",
    )
    .expect_err("unregistered plane must be rejected");
    assert_eq!(missing_err.code, "execution_plane_unavailable");
    assert_eq!(
        runtime.session_plane(&session_id).id,
        PlaneId::native_skarn()
    );

    // Register an available hanging fake plane and switch to it.
    let mut hang_spec = ExternalCliSpec::claude_agent();
    hang_spec.fixed_executable = Some(exe);
    hang_spec.fixed_env = vec![(FAKE_MODE_ENV.into(), "claude_hang".into())];
    hang_spec.build_args = Arc::new(|_| fake_entry_args());
    runtime
        .sessions()
        .planes()
        .register(Arc::new(ExternalCliPlane::new(hang_spec)));

    set_plane_cmd(
        &runtime,
        &ws_id,
        &session_id,
        PlaneId::claude_agent_cli(),
        "set-valid",
    )
    .expect("switch to available plane");

    // Verify both live (`AgentsSnapshotDto`) and disk summary DTOs reflect persisted plane_id.
    let live_snap = runtime.agents_snapshot();
    let live = live_snap
        .sessions
        .iter()
        .find(|s| s.session_id == session_id)
        .expect("live session");
    assert_eq!(live.plane_id, PlaneId::claude_agent_cli());
    let snap = runtime.bootstrap();
    let summary = snap
        .agent_sessions
        .iter()
        .find(|s| s.session_id == session_id)
        .expect("durable summary");
    assert_eq!(summary.plane_id, PlaneId::claude_agent_cli());

    // Start a streaming turn and verify SetSessionPlane refuses mid-stream switch.
    let mut rx = runtime.subscribe();
    send_agent_cmd(&runtime, &ws_id, &session_id, "req-busy-switch", "wait");
    skarn_runtime::async_rt::block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Ok(ev) = rx.recv().await {
                if let Some(env) = ev.envelope() {
                    if let FrontendEvent::ChatDelta(d) = &env.payload {
                        if d.request_id.as_str() == "req-busy-switch" {
                            return;
                        }
                    }
                }
            }
            panic!("channel closed");
        })
        .await
        .expect("waiting for streaming delta timed out");
    });

    let busy_err = set_plane_cmd(
        &runtime,
        &ws_id,
        &session_id,
        PlaneId::native_skarn(),
        "set-during-stream",
    )
    .expect_err("mid-stream switch must be rejected");
    assert_eq!(busy_err.code, "session_busy");
    assert_eq!(
        runtime
            .agents_snapshot()
            .sessions
            .iter()
            .find(|s| s.session_id == session_id)
            .unwrap()
            .plane_id,
        PlaneId::claude_agent_cli()
    );

    // Stop the turn and verify a fresh runtime reloads the persisted plane_id from disk.
    stop_cmd(&runtime, &ws_id, &session_id, "req-busy-switch");
    skarn_runtime::async_rt::block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Ok(ev) = rx.recv().await {
                if let Some(env) = ev.envelope() {
                    if let FrontendEvent::AgentTurnDone(d) = &env.payload {
                        if d.request_id.as_str() == "req-busy-switch" {
                            return;
                        }
                    }
                }
            }
            panic!("channel closed");
        })
        .await
        .expect("stop wait timed out");
    });

    let repo_dir = tmp.path().join("repo");
    let reloaded = SkarnRuntime::from_settings_path_without_keyring(
        tmp.path().join("app-data").join("settings.json"),
    );
    let open_env = RequestEnvelope {
        protocol_version: PROTOCOL_VERSION,
        workspace_id: Some(WorkspaceId::new("no-workspace").unwrap()),
        core_instance_id: Some(reloaded.event_log().core_instance_id()),
        request_id: RequestId::new("cmd-reopen").unwrap(),
        session_id: None,
        payload: FrontendCommand::OpenFolderAt {
            root: repo_dir.to_string_lossy().into_owned(),
        },
    };
    reloaded.dispatch_result(open_env).expect("reopen repo");
    let reloaded_summary = reloaded
        .bootstrap()
        .agent_sessions
        .into_iter()
        .find(|s| s.session_id == session_id)
        .expect("reloaded summary");
    assert_eq!(reloaded_summary.plane_id, PlaneId::claude_agent_cli());
}

#[test]
fn agy_usage_probe_respects_ttl_cache_and_explicit_refresh_bypass_and_claude_persists() {
    let (tmp, runtime, ws_id, session_id, _wt_root) = setup_worktree_runtime();
    let exe = std::env::current_exe().unwrap();
    let count_file = tmp.path().join("agy-usage-count.txt");

    // 1. Register fake Antigravity shim verifying exact `usage --json` argv and pure JSON stdout.
    let fake_agy_path = write_fake_agy_usage_shim(tmp.path(), &count_file);
    let mut agy_spec = AcpPlaneSpec::antigravity();
    agy_spec.fixed_executable = Some((fake_agy_path, vec!["acp".into()]));
    runtime
        .sessions()
        .planes()
        .register(Arc::new(AcpPlane::new(agy_spec)));

    // First post-turn settle probe (force = false) spawns once -> 82% left.
    let mut rx = runtime.subscribe();
    runtime
        .sessions()
        .refresh_plane_usage(
            runtime.event_log(),
            &PlaneId::antigravity_acp(),
            false,
            None,
        )
        .expect("first agy probe");
    let snap1 = skarn_runtime::async_rt::block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Ok(ev) = rx.recv().await {
                if let Some(env) = ev.envelope() {
                    if let FrontendEvent::PlaneUsageUpdated { snapshot } = &env.payload {
                        if snapshot.plane_id == PlaneId::antigravity_acp() {
                            return snapshot.clone();
                        }
                    }
                }
            }
            panic!("channel closed");
        })
        .await
        .expect("agy probe 1 timed out")
    });
    assert_eq!(snap1.status, skarn_protocol::PlaneUsageStatus::Available);
    assert!((snap1.groups[0].windows[0].remaining_percent - 82.0).abs() < 0.01);
    assert_eq!(std::fs::read_to_string(&count_file).unwrap().trim(), "1");

    // Second post-turn settle probe (force = false) hits 60s TTL cache -> count stays "1".
    runtime
        .sessions()
        .refresh_plane_usage(
            runtime.event_log(),
            &PlaneId::antigravity_acp(),
            false,
            None,
        )
        .expect("cached agy probe");
    let snap_cached = skarn_runtime::async_rt::block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Ok(ev) = rx.recv().await {
                if let Some(env) = ev.envelope() {
                    if let FrontendEvent::PlaneUsageUpdated { snapshot } = &env.payload {
                        if snapshot.plane_id == PlaneId::antigravity_acp() {
                            return snapshot.clone();
                        }
                    }
                }
            }
            panic!("channel closed");
        })
        .await
        .expect("agy cached emit timed out")
    });
    assert!((snap_cached.groups[0].windows[0].remaining_percent - 82.0).abs() < 0.01);
    assert_eq!(std::fs::read_to_string(&count_file).unwrap().trim(), "1");

    // Explicit `FrontendCommand::RefreshPlaneUsage` bypasses TTL -> count becomes "2", 14% left.
    let refresh_env = RequestEnvelope {
        protocol_version: PROTOCOL_VERSION,
        workspace_id: Some(ws_id.clone()),
        core_instance_id: Some(runtime.event_log().core_instance_id()),
        request_id: RequestId::new("cmd-refresh-agy").unwrap(),
        session_id: None,
        payload: FrontendCommand::RefreshPlaneUsage {
            plane_id: PlaneId::antigravity_acp(),
        },
    };
    runtime
        .dispatch_result(refresh_env)
        .expect("explicit RefreshPlaneUsage");
    let snap2 = skarn_runtime::async_rt::block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Ok(ev) = rx.recv().await {
                if let Some(env) = ev.envelope() {
                    if let FrontendEvent::PlaneUsageUpdated { snapshot } = &env.payload {
                        if snapshot.plane_id == PlaneId::antigravity_acp() {
                            return snapshot.clone();
                        }
                    }
                }
            }
            panic!("channel closed");
        })
        .await
        .expect("agy forced probe timed out")
    });
    assert!((snap2.groups[0].windows[0].remaining_percent - 14.0).abs() < 0.01);
    assert_eq!(std::fs::read_to_string(&count_file).unwrap().trim(), "2");

    // 2. Claude passive `rate_limit_event` capture + secret-free cache persistence.
    let mut claude_spec = ExternalCliSpec::claude_agent();
    claude_spec.fixed_executable = Some(exe);
    claude_spec.fixed_env = vec![(FAKE_MODE_ENV.into(), "claude_ok".into())];
    claude_spec.build_args = Arc::new(|_| fake_entry_args());
    let claude_plane = Arc::new(ExternalCliPlane::new(claude_spec));
    let app_data_dir = tmp.path().join("app-data");
    claude_plane.configure_usage_cache_dir(&app_data_dir);
    runtime.sessions().planes().register(claude_plane);

    set_plane_cmd(
        &runtime,
        &ws_id,
        &session_id,
        PlaneId::claude_agent_cli(),
        "set-claude-usage",
    )
    .expect("set claude plane");

    let mut rx_claude = runtime.subscribe();
    send_agent_cmd(
        &runtime,
        &ws_id,
        &session_id,
        "req-claude-usage",
        "SKARN_STDIN_MARKER test",
    );
    let claude_ev = skarn_runtime::async_rt::block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Ok(ev) = rx_claude.recv().await {
                if let Some(env) = ev.envelope() {
                    if let FrontendEvent::PlaneUsageUpdated { snapshot } = &env.payload {
                        if snapshot.plane_id == PlaneId::claude_agent_cli() {
                            return snapshot.clone();
                        }
                    }
                }
            }
            panic!("channel closed");
        })
        .await
        .expect("claude rate_limit_event timed out")
    });
    assert_eq!(
        claude_ev.status,
        skarn_protocol::PlaneUsageStatus::Available
    );
    assert!((claude_ev.groups[0].windows[0].remaining_percent - 70.0).abs() < 0.01);
    assert!((claude_ev.groups[0].windows[1].remaining_percent - 88.0).abs() < 0.01);

    let cache_file = skarn_runtime::plane_usage::claude_usage_cache_path(&app_data_dir);
    let persisted =
        skarn_runtime::plane_usage::load_cached_usage(&cache_file, &PlaneId::claude_agent_cli())
            .expect("claude usage cache persisted on disk");
    assert_eq!(persisted.groups[0].windows.len(), 2);

    // Unsupported planes report honest `Unsupported` status without fabricating percentages.
    assert_eq!(
        runtime.plane_usage(&PlaneId::native_skarn()).status,
        skarn_protocol::PlaneUsageStatus::Unsupported
    );
    assert_eq!(
        runtime.plane_usage(&PlaneId::gemini_cli_acp()).status,
        skarn_protocol::PlaneUsageStatus::Unsupported
    );
}

#[test]
fn cold_vs_warm_launch_stages_mid_handshake_cancel_and_init_error() {
    use skarn_protocol::PlaneLaunchStage;

    // 1. Fake `codex app-server`: Turn 1 emits Spawning -> Initializing -> OpeningSession and
    //    clears on first event; Turn 2 on the same alive subprocess emits ZERO launch stages.
    {
        let (_dir, runtime, ws_id, sid, _wt_root) = setup_worktree_runtime();
        let mut spec = CodexAppServerSpec::codex();
        spec.fixed_executable = Some(std::env::current_exe().unwrap());
        spec.base_args = fake_entry_args();
        spec.fixed_env = vec![(FAKE_MODE_ENV.into(), "codex_full".into())];
        runtime
            .sessions()
            .planes()
            .register(Arc::new(CodexAppServerPlane::new(spec)));
        set_plane_cmd(
            &runtime,
            &ws_id,
            &sid,
            PlaneId::codex_app_server(),
            "set-codex-launch",
        )
        .expect("set codex plane");

        let mut rx = runtime.subscribe();
        send_agent_cmd(
            &runtime,
            &ws_id,
            &sid,
            "req-codex-launch-1",
            "run-codex-turn-1",
        );
        let turn1_stages = skarn_runtime::async_rt::block_on(async {
            let mut stages = Vec::new();
            tokio::time::timeout(Duration::from_secs(10), async {
                while let Ok(ev) = rx.recv().await {
                    if let Some(env) = ev.envelope() {
                        if env.session_id.as_ref() != Some(&sid) {
                            continue;
                        }
                        match &env.payload {
                            FrontendEvent::PlaneLaunchStateChanged {
                                launch_state: Some(s),
                                ..
                            } => stages.push(s.stage),
                            FrontendEvent::ApprovalNeeded(a) => {
                                approve_cmd(
                                    &runtime,
                                    &ws_id,
                                    &sid,
                                    "req-codex-launch-1",
                                    &a.approval_id,
                                    DecisionDto::Approve,
                                );
                            }
                            FrontendEvent::AgentTurnDone(_) => break,
                            _ => {}
                        }
                    }
                }
            })
            .await
            .expect("codex turn 1 timed out");
            stages
        });
        assert_eq!(
            turn1_stages,
            vec![
                PlaneLaunchStage::Spawning,
                PlaneLaunchStage::Initializing,
                PlaneLaunchStage::OpeningSession,
            ]
        );
        assert!(runtime
            .agents_snapshot()
            .sessions
            .iter()
            .find(|s| s.session_id == sid)
            .unwrap()
            .launch_state
            .is_none());

        // Turn 2 on the same alive subprocess: ZERO launch stages emitted (warm turn).
        let mut rx2 = runtime.subscribe();
        send_agent_cmd(&runtime, &ws_id, &sid, "req-codex-launch-2", "cancel-me");
        let turn2_stages = skarn_runtime::async_rt::block_on(async {
            let mut stages = Vec::new();
            let mut sent_cancel = false;
            tokio::time::timeout(Duration::from_secs(10), async {
                while let Ok(ev) = rx2.recv().await {
                    if let Some(env) = ev.envelope() {
                        if env.session_id.as_ref() != Some(&sid) {
                            continue;
                        }
                        match &env.payload {
                            FrontendEvent::PlaneLaunchStateChanged {
                                launch_state: Some(s),
                                ..
                            } => stages.push(s.stage),
                            FrontendEvent::ChatDelta(d)
                                if d.request_id.as_str() == "req-codex-launch-2"
                                    && !sent_cancel =>
                            {
                                sent_cancel = true;
                                stop_cmd(&runtime, &ws_id, &sid, "req-codex-launch-2");
                            }
                            FrontendEvent::AgentTurnDone(_) => break,
                            _ => {}
                        }
                    }
                }
            })
            .await
            .expect("codex turn 2 timed out");
            stages
        });
        assert!(
            turn2_stages.is_empty(),
            "warm Codex turn must emit zero launch stages, got {turn2_stages:?}"
        );
    }

    // 2. Fake `agy acp`: Turn 1 cold stages -> Turn 2 warm (zero launch stages).
    {
        let (_dir, runtime, ws_id, sid, _wt_root) = setup_worktree_runtime();
        let mut spec = AcpPlaneSpec::antigravity();
        spec.fixed_executable = Some((std::env::current_exe().unwrap(), fake_entry_args()));
        spec.fixed_env = vec![(FAKE_MODE_ENV.into(), "acp_full".into())];
        runtime
            .sessions()
            .planes()
            .register(Arc::new(AcpPlane::new(spec)));
        set_plane_cmd(
            &runtime,
            &ws_id,
            &sid,
            PlaneId::antigravity_acp(),
            "set-acp-launch",
        )
        .expect("set acp plane");

        let mut rx = runtime.subscribe();
        send_agent_cmd(&runtime, &ws_id, &sid, "req-acp-launch-1", "run-acp-turn-1");
        let turn1_stages = skarn_runtime::async_rt::block_on(async {
            let mut stages = Vec::new();
            tokio::time::timeout(Duration::from_secs(10), async {
                while let Ok(ev) = rx.recv().await {
                    if let Some(env) = ev.envelope() {
                        if env.session_id.as_ref() != Some(&sid) {
                            continue;
                        }
                        match &env.payload {
                            FrontendEvent::PlaneLaunchStateChanged {
                                launch_state: Some(s),
                                ..
                            } => stages.push(s.stage),
                            FrontendEvent::ApprovalNeeded(a) => {
                                approve_cmd(
                                    &runtime,
                                    &ws_id,
                                    &sid,
                                    "req-acp-launch-1",
                                    &a.approval_id,
                                    DecisionDto::Approve,
                                );
                            }
                            FrontendEvent::AgentTurnDone(_) => break,
                            _ => {}
                        }
                    }
                }
            })
            .await
            .expect("acp turn 1 timed out");
            stages
        });
        assert_eq!(
            turn1_stages,
            vec![
                PlaneLaunchStage::Spawning,
                PlaneLaunchStage::Initializing,
                PlaneLaunchStage::OpeningSession,
            ]
        );
        assert!(runtime
            .agents_snapshot()
            .sessions
            .iter()
            .find(|s| s.session_id == sid)
            .unwrap()
            .launch_state
            .is_none());

        let mut rx2 = runtime.subscribe();
        send_agent_cmd(&runtime, &ws_id, &sid, "req-acp-launch-2", "run-acp-turn-2");
        let turn2_stages = skarn_runtime::async_rt::block_on(async {
            let mut stages = Vec::new();
            let mut sent_cancel = false;
            tokio::time::timeout(Duration::from_secs(10), async {
                while let Ok(ev) = rx2.recv().await {
                    if let Some(env) = ev.envelope() {
                        if env.session_id.as_ref() != Some(&sid) {
                            continue;
                        }
                        match &env.payload {
                            FrontendEvent::PlaneLaunchStateChanged {
                                launch_state: Some(s),
                                ..
                            } => stages.push(s.stage),
                            FrontendEvent::ChatDelta(d)
                                if d.request_id.as_str() == "req-acp-launch-2"
                                    && d.text == "turn2-waiting"
                                    && !sent_cancel =>
                            {
                                sent_cancel = true;
                                stop_cmd(&runtime, &ws_id, &sid, "req-acp-launch-2");
                            }
                            FrontendEvent::AgentTurnDone(_) => break,
                            _ => {}
                        }
                    }
                }
            })
            .await
            .expect("acp turn 2 timed out");
            stages
        });
        assert!(
            turn2_stages.is_empty(),
            "warm ACP turn must emit zero launch stages, got {turn2_stages:?}"
        );
    }

    // 3. Cancel mid-handshake (`initialize` hangs): kills child cleanly and clears launch_state.
    for is_codex in [true, false] {
        let (_dir, runtime, ws_id, sid, _wt_root) = setup_worktree_runtime();
        let pid = if is_codex {
            let mut spec = CodexAppServerSpec::codex();
            spec.fixed_executable = Some(std::env::current_exe().unwrap());
            spec.base_args = fake_entry_args();
            spec.fixed_env = vec![(FAKE_MODE_ENV.into(), "codex_launch_hang_init".into())];
            runtime
                .sessions()
                .planes()
                .register(Arc::new(CodexAppServerPlane::new(spec)));
            PlaneId::codex_app_server()
        } else {
            let mut spec = AcpPlaneSpec::antigravity();
            spec.fixed_executable = Some((std::env::current_exe().unwrap(), fake_entry_args()));
            spec.fixed_env = vec![(FAKE_MODE_ENV.into(), "acp_launch_hang_init".into())];
            runtime
                .sessions()
                .planes()
                .register(Arc::new(AcpPlane::new(spec)));
            PlaneId::antigravity_acp()
        };
        set_plane_cmd(&runtime, &ws_id, &sid, pid, "set-cancel-init-launch")
            .expect("set cancel plane");

        let mut rx = runtime.subscribe();
        let req_id = if is_codex {
            "req-codex-cancel-init"
        } else {
            "req-acp-cancel-init"
        };
        send_agent_cmd(&runtime, &ws_id, &sid, req_id, "hang-me");

        let done = skarn_runtime::async_rt::block_on(async {
            let mut sent_stop = false;
            let mut done_ev = None;
            tokio::time::timeout(Duration::from_secs(5), async {
                while let Ok(ev) = rx.recv().await {
                    if let Some(env) = ev.envelope() {
                        if env.session_id.as_ref() != Some(&sid) {
                            continue;
                        }
                        match &env.payload {
                            FrontendEvent::PlaneLaunchStateChanged {
                                launch_state: Some(s),
                                ..
                            } if s.stage == PlaneLaunchStage::Initializing && !sent_stop => {
                                sent_stop = true;
                                stop_cmd(&runtime, &ws_id, &sid, req_id);
                            }
                            FrontendEvent::AgentTurnDone(d) => {
                                done_ev = Some(d.clone());
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            })
            .await
            .expect("mid-handshake cancel must terminate quickly");
            done_ev.expect("AgentTurnDone")
        });
        assert!(!done.completed);
        assert!(runtime
            .agents_snapshot()
            .sessions
            .iter()
            .find(|s| s.session_id == sid)
            .unwrap()
            .launch_state
            .is_none());
    }

    // 4. Error during `initialize` clears `launch_state` atomically (never stranded).
    {
        let (_dir, runtime, ws_id, sid, _wt_root) = setup_worktree_runtime();
        let mut spec = CodexAppServerSpec::codex();
        spec.fixed_executable = Some(std::env::current_exe().unwrap());
        spec.base_args = fake_entry_args();
        spec.fixed_env = vec![(FAKE_MODE_ENV.into(), "codex_init_err".into())];
        runtime
            .sessions()
            .planes()
            .register(Arc::new(CodexAppServerPlane::new(spec)));
        set_plane_cmd(
            &runtime,
            &ws_id,
            &sid,
            PlaneId::codex_app_server(),
            "set-codex-launch",
        )
        .expect("set codex plane");

        let mut rx = runtime.subscribe();
        send_agent_cmd(&runtime, &ws_id, &sid, "req-codex-init-err", "fail-init");
        let done = skarn_runtime::async_rt::block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while let Ok(ev) = rx.recv().await {
                    if let Some(env) = ev.envelope() {
                        if env.session_id.as_ref() != Some(&sid) {
                            continue;
                        }
                        if let FrontendEvent::AgentTurnDone(d) = &env.payload {
                            return d.clone();
                        }
                    }
                }
                panic!("channel closed");
            })
            .await
            .expect("codex init err timed out")
        });
        assert!(!done.completed);
        assert!(done.error.is_some());
        assert!(runtime
            .agents_snapshot()
            .sessions
            .iter()
            .find(|s| s.session_id == sid)
            .unwrap()
            .launch_state
            .is_none());
    }

    // 5. ExternalCliPlane (Claude Agent) emits `Spawning` and clears on first `stream-json` frame.
    {
        let (_dir, runtime, ws_id, sid, _wt_root) = setup_worktree_runtime();
        let mut spec = ExternalCliSpec::claude_agent();
        spec.fixed_executable = Some(std::env::current_exe().unwrap());
        spec.build_args = Arc::new(|_| fake_entry_args());
        spec.fixed_env = vec![(FAKE_MODE_ENV.into(), "claude_ok".into())];
        runtime
            .sessions()
            .planes()
            .register(Arc::new(ExternalCliPlane::new(spec)));
        set_plane_cmd(
            &runtime,
            &ws_id,
            &sid,
            PlaneId::claude_agent_cli(),
            "set-claude-launch",
        )
        .expect("set claude plane");

        let mut rx = runtime.subscribe();
        send_agent_cmd(
            &runtime,
            &ws_id,
            &sid,
            "req-claude-launch",
            "SKARN_STDIN_MARKER hi",
        );
        let (stages, saw_clear) = skarn_runtime::async_rt::block_on(async {
            let mut stages = Vec::new();
            let mut saw_clear = false;
            tokio::time::timeout(Duration::from_secs(10), async {
                while let Ok(ev) = rx.recv().await {
                    if let Some(env) = ev.envelope() {
                        if env.session_id.as_ref() != Some(&sid) {
                            continue;
                        }
                        match &env.payload {
                            FrontendEvent::PlaneLaunchStateChanged { launch_state, .. } => {
                                if let Some(s) = launch_state {
                                    stages.push(s.stage);
                                } else {
                                    saw_clear = true;
                                }
                            }
                            FrontendEvent::AgentTurnDone(_) => break,
                            _ => {}
                        }
                    }
                }
            })
            .await
            .expect("claude launch test timed out");
            (stages, saw_clear)
        });
        assert_eq!(stages, vec![PlaneLaunchStage::Spawning]);
        assert!(
            saw_clear,
            "Claude Agent launch state must clear on first frame"
        );
        assert!(runtime
            .agents_snapshot()
            .sessions
            .iter()
            .find(|s| s.session_id == sid)
            .unwrap()
            .launch_state
            .is_none());
    }
}

fn write_fake_agy_usage_shim(dir: &Path, count_file: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let shim = dir.join("fake-agy.cmd");
        let marker = dir.join("agy-call-1.marker");
        let body = format!(
            "@echo off\r\n\
             if not \"%~1\"==\"usage\" exit /b 2\r\n\
             if not \"%~2\"==\"--json\" exit /b 3\r\n\
             if not exist \"{marker}\" (\r\n\
               >\"{count}\" echo 1\r\n\
               >\"{marker}\" echo 1\r\n\
               echo {{\"status\":\"SUCCESS\",\"command\":{{\"data\":{{\"credits\":{{\"balance\":100}},\"groups\":[{{\"name\":\"Gemini Models\",\"buckets\":[{{\"id\":\"b1\",\"window\":\"five_hour\",\"remaining_percent\":82.0,\"resets_at\":1766920800}},{{\"id\":\"b2\",\"window\":\"weekly\",\"remaining_percent\":91.0,\"resets_at\":1767400000}}]}}]}}}}}}\r\n\
             ) else (\r\n\
               >\"{count}\" echo 2\r\n\
               echo {{\"status\":\"SUCCESS\",\"command\":{{\"data\":{{\"credits\":{{\"balance\":100}},\"groups\":[{{\"name\":\"Gemini Models\",\"buckets\":[{{\"id\":\"b1\",\"window\":\"five_hour\",\"remaining_percent\":14.0,\"resets_at\":1766920800}},{{\"id\":\"b2\",\"window\":\"weekly\",\"remaining_percent\":91.0,\"resets_at\":1767400000}}]}}]}}}}}}\r\n\
             )\r\n",
            marker = marker.display(),
            count = count_file.display(),
        );
        std::fs::write(&shim, body).expect("write fake-agy.cmd");
        shim
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let shim = dir.join("fake-agy");
        let body = format!(
            "#!/bin/sh\n\
             if [ \"$1\" != \"usage\" ] || [ \"$2\" != \"--json\" ]; then exit 2; fi\n\
             COUNT_FILE=\"{count}\"\n\
             PREV=$(cat \"$COUNT_FILE\" 2>/dev/null || echo 0)\n\
             NEXT=$((PREV + 1))\n\
             printf '%s' \"$NEXT\" > \"$COUNT_FILE\"\n\
             if [ \"$NEXT\" -eq 1 ]; then REM=82.0; else REM=14.0; fi\n\
             printf '{{\"status\":\"SUCCESS\",\"command\":{{\"data\":{{\"credits\":{{\"balance\":100}},\"groups\":[{{\"name\":\"Gemini Models\",\"buckets\":[{{\"id\":\"b1\",\"window\":\"five_hour\",\"remaining_percent\":%s,\"resets_at\":1766920800}},{{\"id\":\"b2\",\"window\":\"weekly\",\"remaining_percent\":91.0,\"resets_at\":1767400000}}]}}]}}}}}}\\n' \"$REM\"\n",
            count = count_file.display(),
        );
        std::fs::write(&shim, body).expect("write fake-agy");
        let mut perms = std::fs::metadata(&shim).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&shim, perms).unwrap();
        shim
    }
}

fn write_fake_updater_agy_shim(
    dir: &Path,
    version_file: &Path,
    close_marker: &Path,
    update_marker: &Path,
) -> PathBuf {
    #[cfg(windows)]
    {
        let shim = dir.join("fake-agy-upd.cmd");
        let body = format!(
            "@echo off\r\n\
             if \"%~1\"==\"--version\" (\r\n\
               set /p VER=<\"{ver}\"\r\n\
               call echo v%%VER%%\r\n\
               exit /b 0\r\n\
             )\r\n\
             if \"%~1\"==\"update\" (\r\n\
               if not exist \"{close}\" (\r\n\
                 echo idle subprocess was not closed before update 1>&2\r\n\
                 exit /b 9\r\n\
               )\r\n\
               >\"{ver}\" <nul set /p =1.6.4\r\n\
               >\"{upd}\" echo updated\r\n\
               echo Updated to v1.6.4\r\n\
               exit /b 0\r\n\
             )\r\n\
             exit /b 2\r\n",
            ver = version_file.display(),
            close = close_marker.display(),
            upd = update_marker.display(),
        );
        std::fs::write(&shim, body).expect("write fake-agy-upd.cmd");
        shim
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let shim = dir.join("fake-agy-upd");
        let body = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"--version\" ]; then\n\
               VER=$(cat \"{ver}\")\n\
               printf 'v%s\\n' \"$VER\"\n\
               exit 0\n\
             fi\n\
             if [ \"$1\" = \"update\" ]; then\n\
               if [ ! -f \"{close}\" ]; then\n\
                 echo 'idle subprocess was not closed before update' >&2\n\
                 exit 9\n\
               fi\n\
               printf '1.6.4' > \"{ver}\"\n\
               printf 'updated' > \"{upd}\"\n\
               echo 'Updated to v1.6.4'\n\
               exit 0\n\
             fi\n\
             exit 2\n",
            ver = version_file.display(),
            close = close_marker.display(),
            upd = update_marker.display(),
        );
        std::fs::write(&shim, body).expect("write fake-agy-upd");
        let mut perms = std::fs::metadata(&shim).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&shim, perms).unwrap();
        shim
    }
}

fn write_fake_claude_version_only_shim(dir: &Path, forbidden_update_marker: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let shim = dir.join("fake-claude-ver.cmd");
        let body = format!(
            "@echo off\r\n\
             if \"%~1\"==\"--version\" (\r\n\
               echo 2.1.358 ^(Claude Code^)\r\n\
               exit /b 0\r\n\
             )\r\n\
             >\"{marker}\" echo forbidden\r\n\
             exit /b 9\r\n",
            marker = forbidden_update_marker.display(),
        );
        std::fs::write(&shim, body).expect("write fake-claude-ver.cmd");
        shim
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let shim = dir.join("fake-claude-ver");
        let body = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"--version\" ]; then\n\
               echo '2.1.358 (Claude Code)'\n\
               exit 0\n\
             fi\n\
             echo 'forbidden' > \"{marker}\"\n\
             exit 9\n",
            marker = forbidden_update_marker.display(),
        );
        std::fs::write(&shim, body).expect("write fake-claude-ver");
        let mut perms = std::fs::metadata(&shim).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&shim, perms).unwrap();
        shim
    }
}

#[test]
fn plane_updater_e2e_checks_closes_idle_subprocess_updates_and_reprobes() {
    let (tmp, runtime, ws_id, sid, _repo_dir) = setup_worktree_runtime();
    let version_file = tmp.path().join("agy.version");
    let close_marker = tmp.path().join("agy.closed");
    let update_marker = tmp.path().join("agy.updated");
    std::fs::write(&version_file, "1.6.3").expect("write initial version");

    let fake_cli_shim =
        write_fake_updater_agy_shim(tmp.path(), &version_file, &close_marker, &update_marker);

    // Register a persistent fake ACP plane so an idle subprocess is open before updating.
    let mut spec = AcpPlaneSpec::antigravity();
    spec.fixed_executable = Some((std::env::current_exe().unwrap(), fake_entry_args()));
    spec.fixed_env = vec![
        (FAKE_MODE_ENV.to_owned(), "updater_fake_agy_acp".to_owned()),
        (
            "SKARN_FAKE_CLOSE_MARKER".to_owned(),
            close_marker.to_string_lossy().into_owned(),
        ),
    ];
    runtime
        .sessions()
        .planes()
        .register(Arc::new(AcpPlane::new(spec)));

    let mut rx = runtime.subscribe();
    let set_plane = RequestEnvelope {
        protocol_version: PROTOCOL_VERSION,
        workspace_id: Some(ws_id.clone()),
        core_instance_id: Some(runtime.event_log().core_instance_id()),
        request_id: RequestId::new("cmd-upd-set-agy").unwrap(),
        session_id: Some(sid.clone()),
        payload: FrontendCommand::SetSessionPlane {
            session_id: sid.clone(),
            plane_id: PlaneId::antigravity_acp(),
        },
    };
    runtime.dispatch_result(set_plane).expect("set plane");

    // Complete one turn so the persistent ACP subprocess stays open & idle.
    let send = RequestEnvelope {
        protocol_version: PROTOCOL_VERSION,
        workspace_id: Some(ws_id.clone()),
        core_instance_id: Some(runtime.event_log().core_instance_id()),
        request_id: RequestId::new("cmd-upd-warm-agy").unwrap(),
        session_id: Some(sid.clone()),
        payload: FrontendCommand::SendAgent {
            request_id: RequestId::new("req-upd-warm-agy").unwrap(),
            request: AgentRequestDto {
                session_id: sid.clone(),
                prompt: "warm up".into(),
                model_id: None,
                mode: AgentModeDto::Review,
                reasoning_effort: None,
                system_instructions: None,
                temperature: None,
                editor_context: None,
                attachments: Vec::new(),
                context_mentions: Vec::new(),
            },
        },
    };
    runtime.dispatch_result(send).expect("send warm-up turn");

    skarn_runtime::async_rt::block_on(async {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(
                "/repos/google-antigravity/antigravity-cli/releases/latest",
            ))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({
                "tag_name": "v1.6.4",
                "html_url": "https://example.invalid/release"
            })))
            .mount(&server)
            .await;

        // Wait for the warm-up turn to finish so the ACP subprocess is idle.
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Ok(ev) = rx.recv().await {
                if let Some(env) = ev.envelope() {
                    if matches!(env.payload, FrontendEvent::AgentTurnDone(_)) {
                        break;
                    }
                }
            }
        })
        .await
        .expect("warm-up turn timed out");
        assert!(
            !close_marker.exists(),
            "ACP subprocess should still be idle before update"
        );

        let mut cfg = skarn_runtime::PlaneUpdaterConfig {
            only_overridden_planes: true,
            allow_loopback_http: true,
            ..Default::default()
        };
        cfg.overrides.insert(
            PlaneId::antigravity_acp(),
            skarn_runtime::PlaneCliOverride {
                executable: Some(fake_cli_shim),
                metadata_url: Some(format!(
                    "{}/repos/google-antigravity/antigravity-cli/releases/latest",
                    server.uri()
                )),
                ..Default::default()
            },
        );
        runtime.plane_updater().set_config(cfg);

        // 1. Trigger version check -> detects 1.6.3 < 1.6.4 (UpdateAvailable), zero toasts.
        runtime
            .dispatch_result(RequestEnvelope {
                protocol_version: PROTOCOL_VERSION,
                workspace_id: Some(ws_id.clone()),
                core_instance_id: Some(runtime.event_log().core_instance_id()),
                request_id: RequestId::new("cmd-check-updates").unwrap(),
                session_id: None,
                payload: FrontendCommand::CheckPlaneUpdates,
            })
            .expect("check updates");

        let saw_available = tokio::time::timeout(Duration::from_secs(10), async {
            while let Ok(ev) = rx.recv().await {
                if let Some(env) = ev.envelope() {
                    assert!(
                        !matches!(env.payload, FrontendEvent::Toast(_)),
                        "version check must not emit startup/background toasts"
                    );
                    if let FrontendEvent::PlaneUpdatesChanged { updates } = &env.payload {
                        if let Some(info) = updates.get(&PlaneId::antigravity_acp()) {
                            if info.state == skarn_protocol::PlaneUpdateState::UpdateAvailable {
                                assert_eq!(info.installed_version.as_deref(), Some("1.6.3"));
                                assert_eq!(info.latest_version.as_deref(), Some("1.6.4"));
                                return true;
                            }
                        }
                    }
                }
            }
            false
        })
        .await
        .expect("check update event timed out");
        assert!(saw_available);
        assert!(!update_marker.exists(), "check must never run update");

        // 2. Click Update -> closes idle subprocess FIRST, runs fake update, re-probes -> UpToDate (1.6.4).
        runtime
            .dispatch_result(RequestEnvelope {
                protocol_version: PROTOCOL_VERSION,
                workspace_id: Some(ws_id.clone()),
                core_instance_id: Some(runtime.event_log().core_instance_id()),
                request_id: RequestId::new("cmd-run-agy-update").unwrap(),
                session_id: None,
                payload: FrontendCommand::UpdatePlaneCli {
                    plane_id: PlaneId::antigravity_acp(),
                },
            })
            .expect("start update");

        let saw_up_to_date = tokio::time::timeout(Duration::from_secs(10), async {
            while let Ok(ev) = rx.recv().await {
                if let Some(env) = ev.envelope() {
                    if let FrontendEvent::PlaneUpdatesChanged { updates } = &env.payload {
                        if let Some(info) = updates.get(&PlaneId::antigravity_acp()) {
                            if info.state == skarn_protocol::PlaneUpdateState::UpToDate {
                                assert_eq!(info.installed_version.as_deref(), Some("1.6.4"));
                                return true;
                            }
                            if info.state == skarn_protocol::PlaneUpdateState::Failed {
                                panic!("unexpected update failure: {:?}", info.message);
                            }
                        }
                    }
                }
            }
            false
        })
        .await
        .expect("update completion event timed out");
        assert!(saw_up_to_date);
        assert!(close_marker.exists(), "idle ACP subprocess must be closed");
        assert!(update_marker.exists(), "fake update must have executed");
    });
}

#[test]
fn plane_updater_e2e_terminates_hung_claude_update_on_timeout() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let runtime =
        SkarnRuntime::from_settings_path_without_keyring(tmp.path().join("settings.json"));
    let forbidden_marker = tmp.path().join("claude-forbidden.marker");
    let hang_marker = tmp.path().join("claude-hang.started");
    let fake_claude_ver = write_fake_claude_version_only_shim(tmp.path(), &forbidden_marker);
    let mut rx = runtime.subscribe();

    skarn_runtime::async_rt::block_on(async {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/claude/latest"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string("2.1.359\n"))
            .mount(&server)
            .await;

        let mut cfg = skarn_runtime::PlaneUpdaterConfig {
            only_overridden_planes: true,
            allow_loopback_http: true,
            update_timeout: Duration::from_millis(500),
            ..Default::default()
        };
        cfg.overrides.insert(
            PlaneId::claude_agent_cli(),
            skarn_runtime::PlaneCliOverride {
                executable: Some(fake_claude_ver),
                update_program: Some(std::env::current_exe().unwrap()),
                update_args: Some(fake_entry_args()),
                extra_env: vec![
                    (
                        FAKE_MODE_ENV.to_owned(),
                        "updater_fake_claude_hang".to_owned(),
                    ),
                    (
                        "SKARN_FAKE_UPDATE_MARKER".to_owned(),
                        hang_marker.to_string_lossy().into_owned(),
                    ),
                ],
                metadata_url: Some(format!("{}/claude/latest", server.uri())),
                ..Default::default()
            },
        );
        runtime.plane_updater().set_config(cfg);

        // Version check must ONLY call `--version`, never `update`.
        runtime
            .dispatch_result(RequestEnvelope {
                protocol_version: PROTOCOL_VERSION,
                workspace_id: None,
                core_instance_id: Some(runtime.event_log().core_instance_id()),
                request_id: RequestId::new("cmd-claude-check").unwrap(),
                session_id: None,
                payload: FrontendCommand::CheckPlaneUpdates,
            })
            .expect("check claude updates");

        let saw_available = tokio::time::timeout(Duration::from_secs(10), async {
            while let Ok(ev) = rx.recv().await {
                if let Some(env) = ev.envelope() {
                    if let FrontendEvent::PlaneUpdatesChanged { updates } = &env.payload {
                        if let Some(info) = updates.get(&PlaneId::claude_agent_cli()) {
                            if info.state == skarn_protocol::PlaneUpdateState::UpdateAvailable {
                                assert_eq!(info.installed_version.as_deref(), Some("2.1.358"));
                                assert_eq!(info.latest_version.as_deref(), Some("2.1.359"));
                                return true;
                            }
                        }
                    }
                }
            }
            false
        })
        .await
        .expect("claude check timed out");
        assert!(saw_available);
        assert!(
            !forbidden_marker.exists(),
            "claude update must never run during version check"
        );

        let started = Instant::now();
        runtime
            .dispatch_result(RequestEnvelope {
                protocol_version: PROTOCOL_VERSION,
                workspace_id: None,
                core_instance_id: Some(runtime.event_log().core_instance_id()),
                request_id: RequestId::new("cmd-claude-hang-upd").unwrap(),
                session_id: None,
                payload: FrontendCommand::UpdatePlaneCli {
                    plane_id: PlaneId::claude_agent_cli(),
                },
            })
            .expect("dispatch hung claude update");

        let msg = tokio::time::timeout(Duration::from_secs(10), async {
            while let Ok(ev) = rx.recv().await {
                if let Some(env) = ev.envelope() {
                    if let FrontendEvent::PlaneUpdatesChanged { updates } = &env.payload {
                        if let Some(info) = updates.get(&PlaneId::claude_agent_cli()) {
                            if info.state == skarn_protocol::PlaneUpdateState::Failed {
                                return info.message.clone().unwrap_or_default();
                            }
                        }
                    }
                }
            }
            panic!("did not observe Failed state on hung claude update");
        })
        .await
        .expect("timeout event took too long");

        assert!(
            hang_marker.exists(),
            "hung update process should have started"
        );
        assert!(started.elapsed() < Duration::from_secs(8));
        assert!(
            msg.contains("Claude Agent"),
            "must preserve Claude Agent branding: {msg}"
        );
        assert!(
            !msg.contains("Claude Code"),
            "must not leak Claude Code branding: {msg}"
        );
        assert!(msg.contains("timed out"), "expected timeout wording: {msg}");
    });
}
