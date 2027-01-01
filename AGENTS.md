---
description: Mandatory Rust compilation, Clippy, testing, and multi-agent Swarm build discipline for Skarn.
---

# Rust & Swarm Build Discipline

These rules are mandatory for every agent session and Swarm worker operating in this repository. Never bypass them.

## Precedence & Operating Model

- Closest `AGENTS.md` to the edited file wins; explicit user chat prompts override all files.
- Hierarchy: root `AGENTS.md` -> [crates/AGENTS.md](crates/AGENTS.md) -> [crates/skarn-runtime/AGENTS.md](crates/skarn-runtime/AGENTS.md) and [apps/skarn-gpui/AGENTS.md](apps/skarn-gpui/AGENTS.md).
- **Markdown Polis split:** Read-Only Principal Architect/Judge plans, critiques, and gates lessons; interchangeable write-enabled executors (`Astra`, `Sol`, `Helium`, or future models) implement in isolated worktrees (**1 branch = 1 worktree = 1 atomic task**).

## 1. Swarm Single-Verifier Rule (Zero Cargo Lock Contention)

- Parallel Swarm workers **MUST NOT** run `cargo clippy`, `cargo test`, or `cargo build` concurrently against the shared build directory.
- Workers editing Rust code write their implementation + unit tests and hand off. At most one fast `cargo check -p <small_crate> --lib --locked` is allowed only on an isolated non-GPUI leaf crate when no other worker is running Cargo.
- **Only ONE designated Verifier/Coordinator** runs Cargo checks in a single batched pass after all workers finish writing.
- **NEVER** alternate `RUSTFLAGS`, `--target-dir`, `--features`, or profile flags across commands or workers — doing so thrashes Cargo cache fingerprints and forces full rebuilds.
- Never run tight polling loops on long Cargo commands; wait cleanly for process exit to avoid burning tokens.

## 2. Strict 4-Tier Verification Ladder (Never Over-Compile)

> Omit `--target-dir` from every command. Inherit `CARGO_TARGET_DIR=E:\dev-build\cargo-target\default` and `CARGO_HOME=E:\dev-build\cargo-home` on the Windows build host. Cargo reads `E:\dev-build\cargo-home\config.toml`.

- **Tier 0 — Zero-Cargo Edits**
  - Docs, Markdown, YAML workflows and scripts: **NEVER** invoke `cargo`.
  - Run fast Node/PowerShell repo gates. For Rust comment-only edits, also run `cargo fmt --all -- --check`.
- **Tier 1 — Inner Loop (Zero Linking)**
  - While fixing compiler errors or iterating on types, use **ONLY** `cargo check -p <exact_crate> --lib --locked` (or `--bin skarn-gpui` for binary crates).
  - **NEVER** run `clippy --all-targets` or `cargo test` in the inner loop.
- **Tier 2 — Targeted Crate Verification (Single Link)**
  - Lint only touched crates with `--no-deps` and without compiling unrelated integration tests:
    ```bash
    cargo clippy -p <touched_crates> --lib --bins --no-deps --locked -- -D warnings
    ```
  - Run **ONLY** the affected module/test filter (never full workspace `cargo test` locally):
    - Library crate: `cargo test -p <crate> --lib <module_or_test_filter> --locked`
    - Binary crate (`skarn-gpui`): `cargo test -p skarn-gpui --bin skarn-gpui <filter> --locked`
  - Only compile `--test <specific_integration_test>` when that specific integration test file was touched.
- **Tier 3 — Single Pre-Push Gate (Run ONCE, Only After Pre-Flight Audit)**
  - **MANDATORY ORDER:** Complete BOTH checks **before** running the final gate — never after:
    1. **Privacy / secret scrub:** no real emails, usernames, local paths, tokens, or masked key fragments in `git diff`.
    2. **Linux CI safety audit:** no unguarded `C:\` / `X:\` paths outside `cfg!(windows)` (prefer `tempfile::tempdir()`), `0o755` / `ensure_executable_mode(&path)` on fake Unix scripts before executability checks or spawns, and zero unused imports or lints inside `#[cfg(unix)]` / `#[cfg(not(windows))]` blocks.
  - Run **ONE** final lint pass on touched crates only:
    ```bash
    cargo clippy -p <touched_crates> --all-targets --no-deps --locked -- -D warnings
    ```
  - Let dual-OS GitHub Actions CI verify untouched crates and full workspace integration suites.
- **Tier 4 — Trivial Post-Gate Edits (Zero Second Rebuild)**
  - If a follow-up edit is a comment/privacy scrub, formatting fix, or 1-line test-fixture tweak where production code is unchanged: run **ONLY** `cargo fmt --all -- --check` + the single affected test filter (or push directly to CI).
  - **NEVER** re-run `clippy --all-targets` or broad `cargo test`.

### Evidence Gate

- **Evidence beats confidence:** Paste raw command logs for `cargo fmt --all -- --check`, touched-crate `cargo clippy ... --no-deps --locked -- -D warnings`, targeted `cargo test --locked`, and `cargo deny check` (whenever `Cargo.toml`/`Cargo.lock` changes or on full pre-merge audits) before requesting an audit.
- **HARD STOP after `gh pr create`** — never poll `gh pr checks --watch` or auto-merge.

## 3. Windows Link & RAM Guardrails (16 GB Host)

- Never link multiple heavy Rust binaries concurrently on a 16 GB RAM machine.
- Prefer bundled `rust-lld` in host-local `$CARGO_HOME\config.toml` (or `%USERPROFILE%\.cargo\config.toml` when `CARGO_HOME` is unset — never committed to the repo), using either `rustflags = ["-C", "linker-features=+lld"]` or an explicit `linker` path pointing to the toolchain's `rust-lld.exe`. Do not mix both configs on the same machine.
- Keep `debug = "line-tables-only"` in `[profile.dev]` and `debug = 0` in `[profile.dev.package."*"]` in `Cargo.toml` (leaving `[profile.release]` untouched).
- Keep Cargo parallelism memory-safe (`jobs = 8` max on 16 GB RAM, or `jobs = 6` when usable RAM is ~14 GB) while linking `skarn-gpui` to avoid page-file thrashing.

## 4. Protected main (GH013)

Never push directly to `main`. Branch from updated `origin/main`, push the feature branch and open a PR with `gh pr create`.
Wait for the required **CI Gate** to pass before merging or tagging. It evaluates `repo-gates`, `rust-core-linux`, `rust-gpui-windows` and `rust-gpui-linux` after change detection.

## 5. Further guidance

Read [architecture](docs/ARCHITECTURE.md), [conventions](docs/CONVENTIONS.md) and [lessons](docs/LESSONS.md).
Apply the local rules for [crates](crates/AGENTS.md), [GPUI](apps/skarn-gpui/AGENTS.md) and [runtime](crates/skarn-runtime/AGENTS.md).
Read the [Markdown Polis workflow](.agents/WORKFLOW.md) and [agentic lessons](.agents/lessons.md) (terse pitfall checklist synced with `docs/LESSONS.md`).
Use the [bounded verify loop](.agents/skills/skarn-verify-loop/SKILL.md) to plan changes, limit retries, and record recurring fixes.
