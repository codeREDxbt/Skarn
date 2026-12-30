<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/skarn-wordmark-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/skarn-wordmark-light.svg" />
    <img src="assets/brand/skarn-wordmark-dark.svg" alt="Skarn" width="264" />
  </picture>
  <p>
    <strong>Pure-Rust native GPUI desktop coding-agent workstation for Windows &amp; Linux</strong>
  </p>
  <p>
    Rust · GPUI (native) · Windows 10 / 11 (x64) &amp; Linux (x86_64) · MIT
  </p>
</div>

---

Skarn is a **100% pure-Rust, native GPUI** desktop coding-agent workstation built for speed, tactile restraint, and deterministic control. File mutations, shell commands, and model handoffs flow through an explicit Rust decision kernel (`skarn-decision`), content-addressed turn checkpoints, and dual peer surfaces (`AgentsWindow` + `EditorWindow`) without an Electron or WebView2 runtime tax.

- **~80 MB idle RAM** and compact native Windows &amp; Linux installers (`v0.1.3` measured baseline: 11.09 MiB Windows installer; no Chromium / WebView2 bootstrapper)
- **Multi-plane execution &amp; per-session Git worktrees** supporting `Native Skarn` (BYOK) alongside `Claude Agent` (`claude`), `Codex` (`codex app-server`), `Antigravity` (`agy acp`), `Gemini CLI` (`gemini --acp`), and custom ACP planes using native CLI auth (zero credential proxying), isolated Antigravity profile storage with in-UI OAuth sign-in, and opt-in isolated Git worktrees
- **Branded two-panel plane &amp; model switcher** (`Plane &amp; Provider` + `Models`) with 24 bundled 64×64 provider logos (light/dark monochrome polarity pairs, see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)), quick search (`>10` models), inline `Thinking Effort`, empty-chat plane switching and persistence, and atomic plane+model switching
- **Composer Workspace HUD &amp; quota meters** with plane/worktree switcher, live 5-hour (`5h`) &amp; weekly (`7d`) remaining usage windows (`<= 20%` progressive pill, relative reset countdowns, event-driven zero-polling refresh), active task peek popover, and live context-window telemetry
- **Explicit decision &amp; permission modes** replacing legacy labels with zero-emoji `Review`, `Auto`, and `Autopilot` (plus internal `Read-only (Plan)` via `Shift+Tab`) with risk-reason explanations routed through `skarn-decision`
- **Native ACP `/` slash commands, prompt editing &amp; follow-up queue** with live `available_commands_update` discovery, verbatim pass-through, sent prompt `Edit` (conversation-only rewind, lossless draft restore, external-plane reset), and lossless per-session follow-up queueing with reply-aware steering
- **Cold-start launch emblems &amp; 120 FPS motion** featuring pure-GPUI per-plane `AgentLaunchEmblem` animations (`1.6s` cycle), borderless inline launch status rows, and the **Cleavage Shear** `MonolithIndicator` — honoring `reduce_motion` with strict `0 idle` GPU draws
- **Studio v3 Craft mineral themes** (`Basalt Dark`, `Alabaster Daylight`, `Cordierite Galaxy`) with WCAG 2.1 AA contrast, 58 monochrome vector icons, and bundled `Schibsted Grotesk` + `CommitMono` (`tabular-nums`) typography
- **Dual-window peer workspace &amp; Startup mode** with independent `Skarn — Agents` and `Skarn — Editor` windows (`--agents`, `--editor`, `--both`), `Settings -> Workspace` startup mode (`Agent only`, `Editor only`, `Both`), and per-block virtualized streaming with multi-block native text selection
- **Minisign-verified in-app updater &amp; 1-click CLI updates** (`UPDATES_ENABLED = true`) with fail-closed Ed25519 `SHA256SUMS.txt.minisig` verification (`tag:`/`repo:` trusted-comment match), live download progress, Windows/Linux install handoff, and startup vendor CLI version checks (`agy`, `codex`, `claude`, `gemini`)
- **Lazy on-demand Live Browser** (`wry`, Windows-only, initialized only when opened) alongside a Windows ConPTY / Unix PTY terminal and built-in `git2` workbench

*Current release: `v0.2.0` (native GPUI era) — see [CHANGELOG.md](CHANGELOG.md). This project began as Selora IDE.*

---

## Screenshots

### Settings — Coding Planes & BYOK (Basalt Dark)

![Skarn Settings — Coding Planes and BYOK](docs/assets/skarn-settings-coding-planes.png)

*Local install paths and masked keyring preview are redacted for privacy.*

### Native ACP `/` Slash Commands & Progressive Quota Pill

![Skarn ACP Slash Commands and Quota HUD](docs/assets/skarn-slash-commands.png)

### Cold-Start `AgentLaunchEmblem`, Prompt `Edit` & Follow-Up Queue

![Skarn Cold-Start Launch Emblem and Queue](docs/assets/skarn-launch-emblem.png)

### Agents Window — Basalt Dark

![Skarn Agents — Basalt Dark](docs/assets/skarn-basalt-dark.png)

*Earlier `v0.1.x` baseline capture; updated full-window shots across all three mineral themes are planned.*

### Code Editor & Docked Agents — Basalt Dark

![Skarn Code Editor — Basalt Dark](docs/assets/skarn-basalt-dark-editor.png)

*Earlier `v0.1.x` baseline capture prior to the `v0.2.0` composer and root-script cleanup.*

---

## Windows Installation & Verification

Download `Skarn-Setup-<version>.exe` and its companion `.sha256` checksum (plus `SHA256SUMS.txt` and `SHA256SUMS.txt.minisig` for cryptographic signature verification) from the [Releases](https://github.com/codeREDxbt/Skarn/releases) page (Windows 10 build 17763 / 1809+ or Windows 11, x64).

Verify the downloaded installer with PowerShell before running it:

```powershell
$installer = ".\Skarn-Setup-0.2.0.exe"
$expected  = (Get-Content "$installer.sha256" -Raw).Trim().Split()[0].ToUpper()
$actual    = (Get-FileHash $installer -Algorithm SHA256).Hash.ToUpper()

if ($actual -ne $expected) {
    throw "SHA-256 mismatch! Expected $expected, got $actual"
}
Write-Host "SHA-256 verified: $actual" -ForegroundColor Green
```

If you have [Minisign](https://jedisct1.github.io/minisign/) installed, verify the signed release manifest against Skarn's pinned Ed25519 public key (note `-H` for pre-hashed signatures):

```powershell
minisign -V -H -P RWSPUSkEXyMLHsSHQDxachHHzZ45tlakVEOV0eW9WK/N79UVFRqw4ZlI -m SHA256SUMS.txt -x SHA256SUMS.txt.minisig
```

> **Signing note:** Pre-signing `0.x` builds (including `0.2.0`) do not yet carry a Windows Authenticode signature (`NotSigned`, pending SignPath Foundation approval). The in-app updater is enabled (`UPDATES_ENABLED = true`) and enforces fail-closed **Minisign (Ed25519)** verification over `SHA256SUMS.txt.minisig` with exact `tag:` and `repo:` trusted-comment checks. Always verify manual downloads with the published checksum/signature above before installing; see [CODE_SIGNING.md](CODE_SIGNING.md), [SIGNING.md](SIGNING.md), and [SECURITY.md](SECURITY.md).

---

## Linux Installation & Verification (`x86_64`)

Download `skarn-<version>-x86_64-linux.tar.gz` or `skarn_<version>_amd64.deb` along with `SHA256SUMS.txt` and `SHA256SUMS.txt.minisig` from the [Releases](https://github.com/codeREDxbt/Skarn/releases) page, then verify before installing:

```bash
# Verify Minisign signature (if minisign is installed)
minisign -V -H -P RWSPUSkEXyMLHsSHQDxachHHzZ45tlakVEOV0eW9WK/N79UVFRqw4ZlI -m SHA256SUMS.txt -x SHA256SUMS.txt.minisig

# Verify downloaded Linux package checksum(s)
sha256sum -c --ignore-missing SHA256SUMS.txt

# Option 1: Tarball (user-local under ~/.local, no root required)
tar -xzf skarn-0.2.0-x86_64-linux.tar.gz && ./skarn-0.2.0-x86_64-linux/install.sh

# Option 2: Debian / Ubuntu package
sudo apt install ./skarn_0.2.0_amd64.deb
```

To uninstall a tarball install, run `./skarn-0.2.0-x86_64-linux/install.sh --uninstall`.

> **Runtime note:** Requires a Wayland or X11 display server, a Vulkan driver (`libvulkan1`), and glibc 2.35+ (Ubuntu 22.04+, Debian 12+, Fedora, Arch).

---

## Coding Planes, BYOK Providers & Themes

- **Execution Planes (Settings → `Providers` → Coding Planes):** `Native Skarn` (BYOK), `Claude Agent` (`claude`), `Codex` (`codex app-server`), `Antigravity` (`agy acp`), `Gemini CLI` (`gemini --acp`), and custom ACP planes.
- **BYOK Presets (Skarn Native):** `Anthropic`, `OpenAI`, `NVIDIA NIM`, `Gemini`, `Local / Ollama`, and `Custom endpoint` (any OpenAI-compatible URL).
- **Mineral Themes (Settings → `Appearance`):** `Basalt Dark` (default), `Alabaster Daylight`, and `Cordierite Galaxy`.
- **CLI Launch Flags:** `--agents`, `--editor`, `--both` (overrides `Settings -> Workspace` `Startup mode`: `Agent only`, `Editor only`, `Both`).

---

## Workspace Architecture

11 workspace members: 1 native GPUI desktop application + 10 pure-Rust library crates.

```text
apps/
  skarn-gpui/          Native GPUI dual-window shell (Skarn — Agents + Skarn — Editor),
                       24 bundled brand PNGs, 58 monochrome icons, and AgentLaunchEmblem
crates/
  skarn-core/          Ropey text buffer, positions, and core error/path primitives
  skarn-fs/            Gitignore-aware file tree, fuzzy finder, and workspace search
  skarn-lsp/           Async LSP actor client (Rust & TypeScript)
  skarn-git/           Vendored libgit2 (git2) status, diffs, branches, staging, and worktrees
  skarn-ai/            BYOK streaming client, agent turn loop, compaction, catalogs, and Minisign updater
  skarn-decision/      Deterministic decision FSM, risk gating, CAS checkpoints, and rules
  skarn-workflow/      Sandboxed JS workflow runner with phase/token/cost accounting
  skarn-protocol/      Versioned backend DTOs and command/event contracts
  skarn-settings/      Config persistence and OS keyring store (skarn-ide)
  skarn-runtime/       Shell-agnostic runtime host, ExecutionPlane registry, discovery,
                       installer, CLI updater, and quota bridge
assets/
  brand/               Master Split Hexagonal Mineral Monolith SVGs and wordmarks
  icons/               Generated multi-resolution skarn.ico and Inno Setup wizard BMPs
docs/                  Architecture and evaluation specifications + screenshots (docs/assets/)
installer/             Inno Setup script (skarn.iss) and CRT staging scripts
packaging/linux/       Linux .tar.gz / .deb packaging scripts and XDG desktop entry
scripts/               Release metadata checks, launch script (start.bat), and CI helpers
```

---

## Local Development

**Requirements:** Windows 10/11 (x64) or Linux (`x86_64`, Wayland/X11 + Vulkan + glibc 2.35+), Rust stable (pinned in [rust-toolchain.toml](rust-toolchain.toml)), Node.js (for hygiene/brand gates), and Inno Setup 6.3+ (optional, for Windows installer packaging).

```powershell
# Run in debug/release
cargo run -p skarn-gpui --locked
cargo build --release -p skarn-gpui --locked

# Verification gates
cargo deny check
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --target-dir target -j 2 -- -D warnings
cargo test -p skarn-gpui --locked --target-dir target -j 2
node .agents/skills/skarn-decision-invariants/scripts/check-decision-hygiene.mjs
node .agents/skills/skarn-supply-chain-gate/scripts/check-legacy-refs.mjs --strict
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\check-release-metadata.ps1 -RequireChangelog
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for branch conventions, Conventional Commits, and Studio v3 Craft rules.

---

## Documentation

- [CHANGELOG.md](CHANGELOG.md) — Release history (native GPUI era + archived legacy Tauri releases)
- [CONTRIBUTING.md](CONTRIBUTING.md) — Branching, commit style, and local verification gates
- [CODE_SIGNING.md](CODE_SIGNING.md) — SignPath Foundation code-signing policy and network disclosure
- [SIGNING.md](SIGNING.md) — CI Minisign Ed25519 signing and optional Authenticode setup
- [SECURITY.md](SECURITY.md) — Vulnerability disclosure, trust model, and updater verification
- [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) — Attribution for bundled Lobe Icons brand assets
- [docs/SKARN_REDESIGN_SPEC.md](docs/SKARN_REDESIGN_SPEC.md) — Studio v3 / pure-Rust GPUI architecture spec
- [docs/SKARN_FRONTEND_EVAL_SPEC.md](docs/SKARN_FRONTEND_EVAL_SPEC.md) — Headless GPUI evaluation gates and selectors

---

## Roadmap

| Release | Focus |
|---|---|
| **`v0.2.0`** | **Coding Planes, Worktrees & Minisign Updater (current)**: `ExecutionPlane` / `PlaneRegistry` / `NativeSkarnPlane`, `ExternalCliPlane` (`Claude Agent`), `CodexAppServerPlane` (`Codex`), `AcpPlane` (`Antigravity`, `Gemini CLI`, & custom ACP), isolated Antigravity OAuth & quota bridge, opt-in per-session Git worktrees, 5h/7d Usage HUD, `AgentLaunchEmblem`, 1-click CLI plane updater, branded two-panel plane/model switcher, ACP `/` slash commands, sent prompt `Edit` + follow-up queue, `Review`/`Auto`/`Autopilot` modes, Minisign Ed25519 verified in-app updater, WCAG 2.1 AA design system polish, and `.skarn` workspace path migration |
| **`v0.2.1`** | **Verification & Terminal Polish**: raw PTY toggle, turn checkpoints UI, and LSP closed-loop verification |

---

## Code signing policy

Skarn's application to the SignPath Foundation for free open-source Windows Authenticode code signing is currently **pending** (Authenticode remains log-only with `REQUIRE_AUTHENTICODE = false`). The in-app updater is **enabled** (`UPDATES_ENABLED = true`) and enforces fail-closed **Minisign (Ed25519)** verification over `SHA256SUMS.txt.minisig` before any update is installed. Manual installers should be verified via the published checksums/signatures above.

See [CODE_SIGNING.md](CODE_SIGNING.md) for the full code-signing policy, artifact scope, team roles, privacy/network disclosure, and reporting process.

## Privacy & License

Provider API keys live exclusively in the OS keyring (`skarn-ide`: Windows Credential Manager / Linux Secret Service) and are scrubbed from logs, transcripts, and telemetry events. External coding planes authenticate directly through their own vendor CLIs with zero credential proxying. New workspace state is stored under `.skarn/` with non-destructive read-only fallback for legacy workspace directories. Workspace `local-only` mode blocks outbound cloud inference and updater network checks at the orchestrator boundary.

Licensed under the [MIT License](LICENSE).
