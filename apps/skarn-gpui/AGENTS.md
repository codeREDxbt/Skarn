# GPUI desktop shell

Follow the [root ladder](../../AGENTS.md) and [architecture](../../docs/ARCHITECTURE.md).

- Keep rendering and input non-blocking. Limit file checks to metadata. Offload body reads, decoding and OS keyring queries to background work. Apply runtime events through `RuntimeBridge`.
- Keep general file references in `file_attachments.rs` and image validation and encoding in `image_attachments.rs`. External file labels must never become workspace paths.
- Call `window.request_animation_frame()` only while animation is active. When `is_settled()` passes, snap to the target with zero velocity and stop scheduling frames.
- Run the app with `SKARN_PERF_LOG=1`. Toggle a pane, let it settle and inspect stderr for active animations, renders and notifications. Expect zero idle animation draws.
- Use `overview-*`, `execution-plane-*`, `model-picker-*` and `swarm-*` IDs. Follow [copy conventions](../../docs/CONVENTIONS.md).
- Keep live PTY readers out of `TestScheduler`. Test terminal selection without drawing the terminal.

For Rust changes, the verifier runs `cargo test -p skarn-gpui --bin skarn-gpui <filter> --locked`.
