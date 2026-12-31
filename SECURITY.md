# Security Policy

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, report suspected vulnerabilities privately via GitHub Security Advisories:

- <https://github.com/codeREDxbt/Skarn/security/advisories/new>

Include a clear summary, affected version (`Skarn-Setup-<version>.exe`, Linux package, or commit SHA), minimal reproduction steps, and impact. Expect an initial acknowledgment within 7 days.

## Supported Versions

Only the latest release on `main` (currently the **`0.2.x`** native GPUI line) receives security fixes. Legacy Tauri releases are archived and unsupported.

## Workspace Trust Model

Skarn treats every workspace folder as **untrusted** until explicitly approved:

- **Permission & decision modes:** Zero-emoji **`Review`**, **`Auto`**, and **`Autopilot`** modes (plus internal **`Read-only (Plan)`** via `Shift+Tab`) gate file edits and command execution through `skarn-decision` with risk-reason explanations.
- **Asymmetric risk gating:** High- and critical-risk actions require explicit user approval under gated modes, with workspace snapshot checks before mutation to prevent TOCTOU drift.
- **Credential isolation:** BYOK provider API keys are stored primarily in the OS keyring (`skarn-ide`: Windows Credential Manager / Linux Secret Service) and are scrubbed from logs, transcripts, and telemetry events. When the OS credential store is unavailable, a plaintext resilience fallback file (`.api_key` in the Skarn settings directory; see `crates/skarn-settings/src/keyring.rs`) may be used, and optional `brave_search_api_key` configuration may reside in `settings.json` (`crates/skarn-settings/src/settings.rs`). Keys are never written to workspace configs.
- **External execution planes:** External coding planes (`Claude Agent`, `Codex`, `Antigravity`, `Gemini CLI`, and custom ACP planes) authenticate directly via their native vendor CLIs with zero credential proxying. `Antigravity` uses isolated file-backed profile storage and native in-UI OAuth sign-in.
- **Workspace state & `local-only` mode:** New durable workspace state writes exclusively to `.skarn/` (with non-destructive read-only fallback for legacy workspace directories). Enabling workspace `local-only` mode blocks outbound cloud inference and update network requests at the orchestrator boundary.

## Installer Signing & Auto-Updates

- In-app updates are **enabled** (`UPDATES_ENABLED = true` in `crates/skarn-ai/src/updates.rs` and mirrored in `apps/skarn-gpui/src/updates.rs`) with mandatory, fail-closed **Minisign (Ed25519)** verification on both Windows and Linux.
- Before any update artifact is trusted or installed, the updater downloads `SHA256SUMS.txt` and `SHA256SUMS.txt.minisig`, verifies the pre-hashed Ed25519 signature against the pinned public key (`RWSPUSkEXyMLHsSHQDxachHHzZ45tlakVEOV0eW9WK/N79UVFRqw4ZlI`, `allow_legacy = false`), checks exact `tag:<target>` and `repo:<slug>` tokens in the signed trusted comment, and matches the artifact's streaming SHA-256 against the verified manifest.
- Windows Authenticode enforcement (`REQUIRE_AUTHENTICODE = false`) remains log-only while SignPath Foundation approval is pending and never bypasses Minisign verification.
- Manual downloads should be verified with Minisign and/or the published SHA-256 checksums from `https://github.com/codeREDxbt/Skarn/releases`. See [CODE_SIGNING.md](CODE_SIGNING.md) and [SIGNING.md](SIGNING.md) for full signing details.
