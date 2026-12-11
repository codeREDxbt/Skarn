<div align="center">
  <img src="apps/skarn-desktop/src-tauri/icons/128x128.png" alt="Skarn" width="64" height="64" />
  <h1>Skarn</h1>
  <p>
    <strong>Windows desktop code editor and deterministic AI agent workbench</strong>
  </p>
  <p>
    Rust · Tauri v2 (WebView2) · CodeMirror 6 · Windows 10 / 11 (x64) · MIT
  </p>
</div>

---

Skarn pairs a native Rust core with a WebView2 workstation shell. Instead of bolting an unconstrained chat box onto a text editor, Skarn routes file edits, shell commands, and model handoffs through an explicit Rust decision kernel (`skarn-decision`), content-addressed turn checkpoints, and a dual-surface UI where the **Code Editor** and **Standalone Agents Window** operate as independent peer windows.

*Current release line: `v1.0.1` on `main` (see [CHANGELOG.md](CHANGELOG.md)). This project began as Selora IDE.*

---

## Core Capabilities

### 1. Dual-Surface Workbench (`Code Editor` + `Agents Window`)
- **Independent Peer Windows**: Launch into the Code Editor, the Standalone Agents Window (`?surface=agents`), or **Restore Last**, and override per invocation with `--editor` or `--agents`. Closing the Code Editor does not terminate an open Agents window.
- **1-Click Editor Jumps**: Jump straight from agent file previews, unified diffs, or window headers into the Code Editor via **Open Editor** / **Open in Editor**.
- **System Tray Persistence**: Optional **Keep Skarn running in system tray** mode with bundled desktop and tray icon assets (`icon.ico`, `32x32.png`, `128x128.png`, `icon.png`).

### 2. Deterministic Decision Kernel & Safety Boundaries (`skarn-decision`)
- **Four Explicit Permission Modes**: Cycle or select strictly between `Read-only`, `Ask before changes`, `Auto-edit`, and `Full access`.
- **Asymmetric Risk Gating**: High- and critical-risk actions always require explicit user approval regardless of model confidence. Workspace snapshots are re-verified right before mutation to prevent TOCTOU buffer drift.
- **CAS Turn Checkpoints & Undo**: Every turn's file mutations are backed by content-addressed snapshots with preflight conflict detection, allowing clean **Undo turn** and **Reapply** rollbacks without relying solely on `git checkout`.
- **Scoped Approvals & Trace Inspector**: Grant narrowly scoped session or project rules, answer clocked structured questions, and audit every decision lifecycle step in the **Decisions** inspector.

### 3. Agent Workbench, Context Telemetry & Streaming
- **Claude Code-Style Context Window Indicator**: Real-time `ContextWindowUsageDto` telemetry projected from provider token receipts (falling back to post-compaction estimates), rendered as a compact radial ring and breakdown popover (`System & tools`, `Messages`, `Attachments`, `Auto-compact buffer`, `Free space`) with 1-click **Compact context** (`/compact`).
- **Anti-Slop Smooth Streaming Engine**: Adaptive `requestAnimationFrame` token reveal (`useSmoothStreamText`), `React.memo`-isolated settled Markdown blocks (`StreamingMarkdown`) with balanced unclosed 3/4-backtick code fences, and non-hijacking sticky-bottom scroll (`useStickyAutoScroll`) with a **Jump to latest** control.
- **Project-Scoped Threads & Subagents**: Switch active folders or work in `No Project` scratch mode via a viewport-clamped project switcher, spawn background child subagents (visible in the title bar and inspectable read-only), and run multi-phase JavaScript workflow scripts (`skarn-workflow`).
- **Composer Commands & Mentions**: Built-in slash commands (`/compact`, `/plan`, `/review`, `/deepen`, `/browser`, `/new`) and `@` context mentions (`@file`, `@folder`, `@diff`, `@browser`, etc.), plus mid-session model switching with carried or compacted handoffs.

### 4. Editor, LSP, Git, Live Browser & Terminal
- **Editor & Language Intelligence**: CodeMirror 6 multi-tab workspace with breadcrumbs, Find/Replace, workspace regex search, and Rust (`rust-analyzer`) / TypeScript (`typescript-language-server`) LSP diagnostics and go-to-definition (`F12`).
- **Built-in Git (`git2`)**: Stage, unstage, commit, switch branches, stash changes, inspect unified/split diffs, and resolve merge conflicts with Ours/Theirs actions.
- **Embedded Live Browser & ConPTY Terminal**: Inspect local web previews and capture browser context/errors directly into the composer, alongside a multi-tab Windows ConPTY terminal (`PowerShell 7` / `Windows PowerShell`).
- **BYOK Multi-Provider Gateway**: Connect Anthropic, OpenAI, DeepSeek, OpenRouter, GLM, Ollama, or custom OpenAI-compatible endpoints, plus optional decision-tier routing (`Laya`, `Jev`, `Gemini Decisions`, or custom endpoints) and workspace `local-only` privacy enforcement.
- **Studio v3 Mineral Interface**: Three mineral themes (`Basalt Dark`, `Galaxy`, `Daylight`) using bundled `Schibsted Grotesk` and `CommitMono` (`tabular-nums`) typography.

---

## Recent Releases

| Version | Highlights | Details |
|---|---|---|
| **v1.0.1** | Decoupled peer `Agents Window` + `Open in Editor` jumps, configurable Startup Surface & `--agents` / `--editor` flags, tray persistence, `ContextWindowIndicator` + Rust telemetry projection, smooth `rAF` block-memoized streaming Markdown & sticky scroll, viewport-clamped left-rail Project Switcher, `Customizations` / `Automations` Studio v3 polish, bundled PNG icons | [CHANGELOG.md](CHANGELOG.md#101---2026-12-11) |
| **v1.0.0** | Completed Skarn v1.0.0 identity migration (`app.skarn.desktop`, `Skarn-Setup-1.0.0.exe`), Windows Credential Manager (`skarn-ide`) migration with read-back verification, `SKARN_*` env vars, `skarn-dark` theme, Studio v3 token audit | [CHANGELOG.md](CHANGELOG.md#100---2026-11-26) |

---

## Workspace Structure

```text
apps/
  skarn-desktop/
    frontend/          React + TypeScript + CodeMirror 6 + xterm.js Studio v3 UI
    src-tauri/         Tauri v2 host, session engine, window lifecycle, IPC & tray
crates/
  skarn-core/          Ropey text buffer, positions, and core error/path primitives
  skarn-fs/            Gitignore-aware file tree, fuzzy finder, and workspace search
  skarn-editor/        Native editor state and text-manipulation primitives
  skarn-lsp/           Async LSP actor client (Rust & TypeScript)
  skarn-git/           Vendored libgit2 (git2) status, diffs, branches, and staging
  skarn-ai/            BYOK streaming client, agent turn loop, compaction, and catalogs
  skarn-decision/      Deterministic decision FSM, risk gating, CAS checkpoints, and rules
  skarn-workflow/      Sandboxed JS workflow runner with phase/token/cost accounting
  skarn-protocol/      Versioned Rust <-> TypeScript IPC contracts and DTOs
  skarn-settings/      Config persistence and Windows Credential Manager keyring store
  skarn-tokens/        Typed Rust mirror of the Studio v3 design token system
  skarn-ui/            Native egui UI layer
  skarn-app/           Shared desktop runtime wiring and state management
installer/             Inno Setup script (skarn.iss) and staging batch scripts
scripts/               Release metadata and CI validation helpers
```

---

## First Run & CLI Launch

1. Launch Skarn (or pass `--agents` / `--editor` to target a specific surface).
2. Open a project folder from the **Files** sidebar or the **Project Switcher** (or choose **Work without a project** for scratch sessions).
3. Configure an AI provider in **Settings > Trust & Providers** or **Connect** (gateway URL + API key, verified with a connection test).
4. Press `Ctrl+S` to save files, `Ctrl+L` to toggle the Agent dock, or `Ctrl+Shift+Alt+A` to open the standalone Agents Window.

### Launch Flags

| Flag | Behavior |
|---|---|
| `--agents` | Opens directly into the standalone Agents Window, overriding Startup Surface. |
| `--editor` | Opens directly into the Code Editor, overriding Startup Surface. |

---

## Keyboard Shortcuts

### Code Editor Scope

| Shortcut | Action |
|---|---|
| `Ctrl+Shift+P` | Open Command Palette *(rebindable)* |
| `Ctrl+P` | Find in Files *(rebindable)* |
| `Ctrl+L` | Toggle Agent Dock *(rebindable)* |
| `Ctrl+S` | Save Active File *(rebindable)* |
| `Ctrl+Shift+Alt+A` | Open Standalone Agents Window |
| `Ctrl+B` | Toggle Primary Sidebar |
| `Ctrl+J` | Toggle Bottom Dock |
| `Ctrl+Shift+E` / `F` / `G` / `M` | Show Files / Search / Git / Problems |
| `Ctrl+Shift+H` | Toggle Agent Thread History |
| `Ctrl+F` | Find in Editor |
| `F12` | Go to Definition |
| `Ctrl+Comma` | Open Settings |
| `Ctrl+/` | Keyboard Shortcuts Cheatsheet |
| `Ctrl+F4` | Close Active Editor |

### Standalone Agents Window & Composer

| Shortcut | Action |
|---|---|
| `Ctrl+N` | New Session |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / Previous Session |
| `Ctrl+B` / `Ctrl+Alt+B` | Toggle Navigation Rail / Context Pane |
| `Ctrl+O` | Cycle Transcript Density |
| `Ctrl+J` | Toggle Quick Terminal |
| `Shift+Tab` | Cycle Permission Mode (`Read-only` → `Ask before changes` → `Auto-edit` → `Full access`) |
| `Ctrl+Enter` | Steer Active Turn Mid-Flight |

---

## Honest Limitations

- **Windows-only**: Built around WebView2, Windows ConPTY, and Windows Credential Manager; macOS and Linux targets are not supported.
- **Permanent Explorer deletion**: Deleting a file from the **Files** sidebar removes it directly rather than moving it to the Windows Recycle Bin.
- **Unsaved editor buffers**: Open tab paths restore across restarts, but unsaved in-memory buffer edits do not persist after closing.
- **LSP scope**: Language server integration targets Rust and TypeScript; other file types use syntax highlighting only.
- **Limited keybinding rebinding**: Only four global shortcuts (`Ctrl+Shift+P`, `Ctrl+P`, `Ctrl+L`, `Ctrl+S`) are currently user-rebindable.
- **Unsigned early builds**: Release installers are currently unsigned (`NotSigned` — verify published SHA-256 checksums before running) and background auto-update is disabled (`UPDATES_ENABLED = false`).

---

## Build & Verify from Source

**Requirements:** Windows 10 or 11 (64-bit) with WebView2 Runtime, Rust stable (`MSVC` toolchain via [rust-toolchain.toml](rust-toolchain.toml)), Node.js 22, and Inno Setup 6.3+ (for installer packaging).

### Build & Run

```powershell
npm --prefix apps/skarn-desktop/frontend ci
npm --prefix apps/skarn-desktop/frontend run build
cargo build --release -p skarn-desktop --locked
```

- Run locally via `start.bat` (or `launch-skarn.bat`).
- Package the Windows installer via `installer\prebuild.bat`; output lands in `installer\output\`.

### Full Verification Suite

```powershell
# Static craft, IPC parity, decision hygiene, and legacy-brand gates
node .agents/skills/skarn-craft-constitution/scripts/css-audit.mjs --strict --strict-no-legacy-c
node .agents/skills/skarn-migration-guard/scripts/check-ipc-parity.mjs
node .agents/skills/skarn-decision-invariants/scripts/check-decision-hygiene.mjs
node .agents/skills/skarn-supply-chain-gate/scripts/check-legacy-refs.mjs --strict
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\check-release-metadata.ps1

# Frontend typecheck, Vitest suite, and production bundle
npm --prefix apps/skarn-desktop/frontend run typecheck
npm --prefix apps/skarn-desktop/frontend test -- --run
npm --prefix apps/skarn-desktop/frontend run build

# Rust formatting, strict Clippy, and full workspace tests
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --target-dir target -- -D warnings
cargo test --workspace --locked --target-dir target -- --test-threads=1
```

---

## Privacy & Credentials

Never commit API keys, tokens, or `.env` files. Skarn stores provider keys in Windows Credential Manager (`skarn-ide`) and scrubs credentials across logs, transcripts, and telemetry events. Workspace `local-only` privacy mode blocks cloud inference at the orchestrator boundary.

## License

MIT. See [LICENSE](LICENSE).
