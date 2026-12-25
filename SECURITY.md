# Security Policy

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, report suspected vulnerabilities privately via GitHub Security Advisories:

- <https://github.com/codeREDxbt/Skarn/security/advisories/new>

Include a clear summary, affected version (`Skarn-Setup-<version>.exe` or commit SHA), minimal reproduction steps, and impact. Expect an initial acknowledgment within 7 days.

## Supported Versions

Only the latest release on `main` (currently the `0.1.x` native GPUI line) receives security fixes. Legacy Tauri releases are archived and unsupported.

## Workspace Trust Model

Skarn treats every workspace folder as **untrusted** until explicitly approved:

- **Permission modes:** `Read-only`, `Ask before changes`, `Auto-edit`, and `Full access` gate file edits and command execution through `skarn-decision`.
- **Asymmetric risk gating:** High- and critical-risk actions require explicit user approval regardless of model confidence, with workspace snapshot checks before mutation to prevent TOCTOU drift.
- **Credential isolation:** Provider API keys are stored in **Windows Credential Manager** (`skarn-ide`), never in workspace configs or plaintext settings files, and are scrubbed from logs, transcripts, and telemetry events.
- **Local-only privacy mode:** Enabling workspace `local-only` mode blocks outbound cloud inference and update network requests at the orchestrator boundary.

## Installer Signing & Auto-Updates

- Background auto-updates are **compile-time disabled** (`UPDATES_ENABLED = false` in `crates/skarn-ai/src/updates.rs` and mirrored in `apps/skarn-gpui/src/updates.rs`) until Authenticode code signing is configured for releases.
- A companion `.sha256` file verifies download **integrity** only, not publisher **authenticity**. Until signed releases ship, always verify checksums from the official GitHub release page (`https://github.com/codeREDxbt/Skarn/releases`) and see [SIGNING.md](SIGNING.md) for the release-signing policy.
- Do not bypass `UPDATES_ENABLED` or install unsigned update binaries automatically.
