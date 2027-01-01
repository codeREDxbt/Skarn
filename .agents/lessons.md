# Agentic Engineering Lessons

This is the **Judge-gated**, terse pitfall checklist for agents operating in Skarn Studio. It is paired with [docs/LESSONS.md](../docs/LESSONS.md): promote entries here only after a verified recurring fix is approved by the Principal Architect/Judge, and keep `docs/LESSONS.md` synced for human-readable narrative context.

## Entry Template

```markdown
### L-XXX: <Short title>
- **Status:** `ACTIVE` | `RETRACTED`
- **Scope:** `<crate/module or tooling surface>`
- **Symptom:** <observable failure mode>
- **Root Cause:** <verified technical cause>
- **Rule:** <actionable constraint to prevent recurrence>
- **Verify:** <command or inspection proving compliance>
```

## Active Lessons

### L-001: Temporary-Lifetime `std::sync::Mutex` Self-Deadlock
- **Status:** `ACTIVE`
- **Scope:** `crates/skarn-runtime/src/codex_plane.rs` and any `std::sync::Mutex` user
- **Symptom:** Permanent UI or worker hang when reading then removing a map entry (e.g., non-empty map on Codex usage refresh, PR #77).
- **Root Cause:** Chaining `mutex.lock()...and_then(|k| mutex.lock().remove(&k))` keeps the first temporary `MutexGuard` alive until the terminating `;`, causing same-thread re-entry deadlock.
- **Rule:** Never nest `std::sync::Mutex` locks or re-lock inside a combinator; use a single guard (e.g., `BTreeMap::pop_first()`) and drop it before `.await`, subprocess waits, or follow-up calls.
- **Verify:** Inspect diffs for chained `.lock()` calls and run the affected unit test under `cargo test -p <crate> --lib <filter> --locked`.

### L-002: Blocking the GPUI UI Thread
- **Status:** `ACTIVE`
- **Scope:** `apps/skarn-gpui/**`
- **Symptom:** Frame drops or multi-second UI freezes on Wayland/Linux or large workspaces.
- **Root Cause:** Synchronous D-Bus/Secret Service keyring queries (PR #67), subprocess waits, off-Tokio `block_on`, or heavy `std::fs` walks executed on the UI thread.
- **Rule:** Keep rendering/input non-blocking; limit UI-thread filesystem checks to metadata and offload body reads, image decoding, subprocesses, and keyring queries to background executors/runtime with deduplicated in-flight state.
- **Verify:** Source-review touched render/input paths and verify via `cargo test -p skarn-gpui --bin skarn-gpui <filter> --locked` (and `SKARN_PERF_LOG=1` when diagnosing stalls).

### L-003: Idle GPU/CPU Draw Leaks
- **Status:** `ACTIVE`
- **Scope:** `apps/skarn-gpui/**` animations and timers
- **Symptom:** Continuous redraws, elevated idle GPU/CPU usage, or non-terminating spring ticks after a pane or popover settles.
- **Root Cause:** Requesting animation frames unconditionally or using fixed render timers when a spring approaches its target asymptotically.
- **Rule:** Gate `window.request_animation_frame()` strictly on unsettled motion; when `is_settled()` passes (position and velocity), snap to target, call `FrameTickClock::reset()`, and stop scheduling frames. Zero fixed render timers.
- **Verify:** Run headless motion/telemetry tests and inspect `SKARN_PERF_LOG=1` stderr after opening/closing a pane for zero idle animation draws.

### L-004: Windows `\\?\` Verbatim Prefix
- **Status:** `ACTIVE`
- **Scope:** `crates/skarn-fs/**`, path display, and cross-platform path comparisons
- **Symptom:** Broken UI labels, mismatched path equality, or mangled UNC roots after `std::fs::canonicalize` on Windows.
- **Root Cause:** Windows canonicalization adds the `\\?\` (or `\\?\UNC\`) verbatim prefix.
- **Rule:** Call `skarn_fs::strip_verbatim_prefix` for display and comparisons while keeping workspace containment validation separate.
- **Verify:** `cargo test -p skarn-fs --lib --locked` covers drive, UNC, and POSIX path cases.

### L-005: GPUI `.occlude()` Hover-Hitbox & Focus Traps
- **Status:** `ACTIVE`
- **Scope:** `apps/skarn-gpui/**` overlays, popovers, and layered controls
- **Symptom:** Underlying buttons lose hover feedback, clicks fail to register, or keyboard focus gets trapped behind a dismissed or transparent layer.
- **Root Cause:** Overly broad or lingering `.occlude()` calls blocking pointer hit-testing or intercepting focus/event propagation across sibling layers.
- **Rule:** Apply `.occlude()` only to actively visible modal/popover hit regions, keep focus handles scoped to the active surface, and verify dismissal restores pointer and keyboard routing.
- **Verify:** Add or run targeted `#[gpui::test]` interaction checks for hover/click/focus across overlay open and dismiss paths.

### L-006: Non-Deterministic `#[gpui::test]` Host CLI / Live PTY Dependencies
- **Status:** `ACTIVE`
- **Scope:** `apps/skarn-gpui/**` tests and `crates/skarn-runtime/src/terminal*`
- **Symptom:** Flaky or hanging `#[gpui::test]` runs in CI or on machines lacking specific host CLIs.
- **Root Cause:** Live OS PTY readers run outside GPUI's `TestScheduler`, and unmocked host CLI lookups depend on local machine state.
- **Rule:** Keep live PTY readers out of `TestScheduler` (test terminal selection without drawing the terminal tab), run real Unix PTY round-trips in `skarn-runtime` CI, and stub/isolate host CLI paths in tests using `tempfile::tempdir()` with `0o755` on fake Unix scripts.
- **Verify:** Run the affected test filter on headless Linux CI and locally with no external CLI assumptions.

### L-007: Cargo `--target-dir` Thrashing on 16 GB Windows Hosts
- **Status:** `ACTIVE`
- **Scope:** All agent sessions and Swarm workers running Cargo on Windows
- **Symptom:** Full crate rebuilds, multi-gigabyte cache duplication, linker OOM, or page-file thrashing.
- **Root Cause:** Passing divergent `--target-dir`, `RUSTFLAGS`, `--features`, or profile flags across commands, or linking multiple heavy Rust binaries concurrently.
- **Rule:** Omit `--target-dir` everywhere; inherit `CARGO_TARGET_DIR` and `CARGO_HOME` from the host environment and enforce the Single-Verifier Rule in root [AGENTS.md](../AGENTS.md).
- **Verify:** Confirm build commands omit `--target-dir` and only one verifier executes Cargo at a time.

### L-008: Locked-In PR #99 `skarn-runtime` Architectural Boundaries
- **Status:** `ACTIVE`
- **Scope:** `crates/skarn-runtime/**`
- **Symptom:** Audit loops re-escalate already-decided OS process-launch, orphan-tracking, control-plane lock granularity, or public-API stability concerns.
- **Root Cause:** Treating internal desktop-IDE runtime code as a public library or over-engineering kernel-level process supervision beyond verified failure modes.
- **Rule:** Do not propose custom suspended-`CreateProcess` or Linux subreaper terminal launch contracts (use a lightweight workspace-generation guard on in-flight terminal creates instead). Accept Windows Job Objects + Unix explicit cancel-before-reap as the CLI process ownership boundary (no `pidfd`/cgroup orphan tracking). Do not split low-contention updater/login control-plane locks (collapse into one coarse `Mutex` if touched later). Treat `skarn-runtime` as strictly internal with no external API guarantees (narrow unused `pub` exports to `pub(crate)` or delete).
- **Verify:** Check PR/audit proposals against these boundaries before filing findings; cite `L-008` when closing re-escalations.
