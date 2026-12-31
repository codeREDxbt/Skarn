# Skarn architecture

## Workspace dependencies

The root [manifest](../Cargo.toml) lists 11 members. Each row shows direct production dependencies within the workspace. Names in the last column omit `skarn-`. For example, AI uses settings only in tests.

| Member | Responsibility | Depends on |
| --- | --- | --- |
| skarn-core | Buffers and shared editor types | None |
| skarn-fs | Filesystem and path utilities | None |
| skarn-git | Git operations | None |
| skarn-protocol | Commands, events and validated data types | None |
| skarn-workflow | Workflow definitions and execution | None |
| skarn-decision | Decision and policy logic | None |
| skarn-lsp | Language server integration | core |
| skarn-settings | Settings and OS credential storage | core, protocol, decision |
| skarn-ai | Model clients and agent tools | core, fs, decision |
| skarn-runtime | Workspace, sessions and execution | protocol, settings, ai, core, decision, fs, git, lsp, workflow |
| apps/skarn-gpui | Desktop shell | runtime, protocol, ai, settings, core, fs, git, workflow, decision |

## From input to redraw

1. [GPUI](../apps/skarn-gpui/src/main.rs) owns view state and rendering. Keep handlers non-blocking. Limit synchronous file checks to metadata. Move body reads, decoding and keyring work off the UI thread.
2. [RuntimeBridge](../apps/skarn-gpui/src/runtime_bridge.rs) boots `SkarnRuntime` on `skarn_runtime::async_rt` and routes commands. The bridge subscribes to broadcast `RuntimeEvent` updates and applies changes via `AsyncApp::update` and `cx.notify()`. Avoid polling.
3. On Tokio, [SessionEngine](../crates/skarn-runtime/src/sessions.rs) coordinates turns, streaming and approvals. External execution goes through the plane interface. Keep ACP in `acp_plane`, Codex app-server in `codex_plane` and external CLI process handling in `cli_plane`.
4. A state change can start motion. [Springs](../apps/skarn-gpui/src/ui/motion.rs) snap to their target with zero velocity when `is_settled()` passes. Call `window.request_animation_frame()` only while motion remains active. Idle animations must cause zero CPU or GPU draws.

## Attachment boundary

The composer sends [protocol](../crates/skarn-protocol/src/lib.rs) attachment DTOs.

- `AttachmentKindDto::Image` carries validated MIME and base64 data with `path: None`. Allow PNG, JPEG, WebP and GIF, up to four images per message and 5 MiB each.
- `AttachmentKindDto::File` references a regular file by metadata. Inside the workspace, use a relative `WorkspacePath`. For an external drop, keep `path: None` and the normalized absolute path in `label`. Treat that label as untrusted display data. It grants no workspace access.

`WorkspacePath::new` and deserialization reject empty paths, control characters, rooted or drive paths, colons and empty, `.` or `..` segments split on either slash. Before filesystem access, resolve symlinks and verify containment under the workspace root. Lexical validation alone cannot establish containment.
