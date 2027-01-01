# Workspace Crates

Follow the [root AGENTS.md](../AGENTS.md) and [architecture](../docs/ARCHITECTURE.md).

- **One-way DAG:** `skarn-protocol` stays pure DTOs; domain crates never depend on `skarn-runtime`.
- **Mechanical hygiene gates:** Enforced by `node scripts/check-file-sizes.mjs` (file-size ratchet) and `node scripts/check-rust-hygiene.mjs` (zero `gpui` in `crates/`, zero new `#[allow(...)]`, zero `include!`, repo clutter).
- **Strict ownership & zero speculative abstractions:** No premature generic traits, wrapper structs, or unnecessary indirection. Prefer `pub(crate)` / `pub(super)` over `pub`.
- **Lock & concurrency safety:** Never nest `std::sync::Mutex` locks or hold a `MutexGuard` across `.await`, subprocess waits, or combinator re-entry (`L-001`).
- **Linux/POSIX & Windows parity:** Strip Windows `\\?\` verbatim prefixes via `skarn_fs::strip_verbatim_prefix` for display/comparisons (`L-004`). Use `tempfile::tempdir()`, guard `C:\`/`X:\` fixtures with `cfg!(windows)`, and set `0o755` on fake Unix scripts.

For crate-specific rules, see [runtime](skarn-runtime/AGENTS.md).
For Rust changes, the verifier runs `cargo test -p <crate> --lib <filter> --locked`.
