# Engineering lessons

## Windows path display

Canonicalization can introduce the `\\?\` prefix. Use `skarn_fs::strip_verbatim_prefix` for display so verbatim UNC paths retain their network root. Keep workspace validation separate. The [filesystem tests](../crates/skarn-fs/src/lib.rs) cover drive, UNC and POSIX paths.

## Wayland responsiveness

A locked D-Bus Secret Service can stall the UI during a keyring query. [PR #67](https://github.com/codeREDxbt/Skarn/pull/67) moved status queries to `background_executor()` and deduplicated in-flight requests. The same fix cached Linux install detection in `OnceLock`. Keep credential status refreshable.

## Linux CI fixtures

Use `tempfile::tempdir()` for real paths. Guard `C:\` and `X:\` fixtures with `cfg!(windows)` or `#[cfg(windows)]`. Set `0o755` before checking or spawning fake Unix programs. Gate imports with their callers so `#[cfg(unix)]` builds stay warning-free.

## Deterministic GPUI tests

A live OS PTY reader runs outside GPUI's `TestScheduler`. In [inspector tests](../apps/skarn-gpui/src/main.rs), draw a non-PTY tab and assert terminal selection without drawing it. Exercise real Unix PTY round-trips in runtime CI.

## Idle rendering

A spring can approach its target indefinitely. Check both position and velocity with `is_settled()`, snap exactly to the target and stop requesting frames. Verify zero idle animation draws after opening and closing a pane. See [motion tests](../apps/skarn-gpui/src/ui/motion.rs).

## Linking on 16 GB Windows hosts

Keep one verifier and one heavy link at a time. Use host-local `rust-lld`, retain `debug = "line-tables-only"` in development and omit `--target-dir` so all workers reuse the same artifacts. See the [build rules](../AGENTS.md).

## Installer & Credential Continuity

Keep the [Inno Setup](../installer/skarn.iss) `AppId` GUID `{7A3E9C41-5D2B-4E8F-B6A1-9C0D2E4F6A8B}` for in-place upgrades. Keep settings in `%APPDATA%\skarn` and credentials under `skarn-ide` in Windows Credential Manager. After [verifying the credential migration](../crates/skarn-settings/src/keyring.rs), remove plaintext `.api_key` files from both settings directories.

## Temporary-Lifetime `std::sync::Mutex` Self-Deadlock

Never chain `mutex.lock()...and_then(|k| mutex.lock().remove(&k))`. Rust keeps the first temporary `MutexGuard` alive until the terminating `;`. With a non-empty map, the closure tries to acquire the same lock and permanently blocks the UI thread. [PR #77](https://github.com/codeREDxbt/Skarn/pull/77) fixed Codex usage refresh with `BTreeMap::pop_first()` under one guard.

## Runtime broadcast teardown
A worker can upgrade a weak log reference just before runtime teardown and wake GPUI on the wrong thread when it releases the last sender. Close the sender synchronously in `SkarnRuntime::drop` while workers can still hold the log.
