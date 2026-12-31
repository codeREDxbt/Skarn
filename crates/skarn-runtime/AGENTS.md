# Runtime

Follow the [root ladder](../../AGENTS.md) and [architecture](../../docs/ARCHITECTURE.md).

- Keep session lifecycle, turn coordination and approvals in `SessionEngine`. Use the Tokio runtime and publish runtime events for the shell.
- Keep transport details behind the plane interface. Use `acp_plane` for ACP, `codex_plane` for Codex app-server and `cli_plane` for external CLI processes.
- Construct `WorkspacePath` from validated relative paths only. Reject roots, drives, traversal and empty segments. Resolve symlinks and recheck containment before access. Never promote an external attachment label to a workspace path.
- Preserve the Linux CI Unix PTY round-trip in `terminal`. Keep Windows ConPTY assertions Windows-only. Use temporary directories and set Unix script mode to `0o755` before spawning.

For Rust changes, the verifier runs `cargo test -p skarn-runtime --lib <filter> --locked`.
