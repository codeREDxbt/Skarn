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

- **~80 MB idle RAM** and compact native Windows &amp; Linux installers (`v0.1.3` baseline: 11.09 MiB Windows installer; no Chromium / WebView2 bootstrapper)
- **Multi-plane execution &amp; per-session Git worktrees** supporting native Skarn alongside `Claude Agent`, `codex app-server`, `Antigravity` (`agy acp`), `Gemini CLI` (`gemini --acp`), and custom ACP planes using native CLI auth (zero credential proxying), with opt-in isolated worktrees
- **Studio v3 Craft mineral themes** (`Basalt Dark`, `Alabaster Daylight`, `Cordierite Galaxy`) with bundled `Schibsted Grotesk` and `CommitMono` (`tabular-nums`) typography
- **Per-block virtualized streaming** with non-hijacking sticky scroll and native GPUI **Cleavage Shear** monolith activity indicator
- **Branded two-panel plane &amp; model switcher** with official provider logos, quick search (`>10` models), inline thinking effort, atomic plane+model switching, and per-plane CLI version checks with one-click in-app updates
- **Workspace HUD** with plane/worktree switcher, 5-hour &amp; weekly remaining usage windows (`<= 20%` progressive pill), active task peek popover, live context-window telemetry, and explicit permission modes (`Read-only`, `Ask before changes`, `Auto-edit`, `Full access`)
- **Cold-start launch emblems** (`AgentLaunchEmblem`) and native GPUI **Cleavage Shear** monolith activity indicator honoring `reduce_motion` with strict `0 idle` GPU telemetry
- **Minisign-verified in-app updater** (`UPDATES_ENABLED = true`) with fail-closed Ed25519 `SHA256SUMS.txt.minisig` verification, live download progress, and Windows/Linux install handoff
- **Multi-block native text selection** across streamed prose, diffs, and code blocks
- **Lazy on-demand Live Browser** (`wry`, initialized only when opened) alongside a Windows ConPTY / Unix PTY terminal and built-in `git2` workbench

*Current release line: `v0.2.0` (native GPUI era) — see [CHANGELOG.md](CHANGELOG.md). This project began as Selora IDE.*

---

## Screenshots

### Agents Window — Basalt Dark

![Skarn Agents — Basalt Dark](docs/assets/skarn-basalt-dark.png)

### Code Editor & Docked Agents — Basalt Dark

![Skarn Code Editor — Basalt Dark](docs/assets/skarn-basalt-dark-editor.png)

---

## Windows Installation & Verification

Download `Skarn-Setup-<version>.exe` and its companion `.sha256` checksum from the [Releases](https://github.com/codeREDxbt/Skarn/releases) page (Windows 10 build 17763 / 1809+ or Windows 11, x64).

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

> **Signing note:** Pre-signing `0.x` builds (including `0.2.0`) do not yet carry a Windows Authenticode signature (`NotSigned`, pending SignPath Foundation approval). The in-app updater is enabled (`UPDATES_ENABLED = true`) and verifies every release manifest with fail-closed **Minisign (Ed25519)** signatures over `SHA256SUMS.txt.minisig`. Always verify manual downloads with the published SHA-256 checksum above before installing; see [CODE_SIGNING.md](CODE_SIGNING.md) and [SECURITY.md](SECURITY.md).

---

## Linux Installation & Verification (`x86_64`)

Download `skarn-<version>-x86_64-linux.tar.gz` or `skarn_<version>_amd64.deb` along with `SHA256SUMS.txt` from the [Releases](https://github.com/codeREDxbt/Skarn/releases) page, then verify the checksum before installing:

```bash
# Verify downloaded Linux package(s)
sha256sum -c --ignore-missing SHA256SUMS.txt

# Option 1: Tarball (user-local under ~/.local, no root required)
tar -xzf skarn-0.2.0-x86_64-linux.tar.gz && ./skarn-0.2.0-x86_64-linux/install.sh

# Option 2: Debian / Ubuntu package
sudo apt install ./skarn_0.2.0_amd64.deb
```

To uninstall a tarball install, run `./skarn-0.2.0-x86_64-linux/install.sh --uninstall`.

> **Runtime note:** Requires a Wayland or X11 display server, a Vulkan driver (`libvulkan1`), and glibc 2.35+ (Ubuntu 22.04+, Debian 12+, Fedora, Arch).

---

## Workspace Architecture

11 workspace members: 1 native GPUI desktop application + 10 pure-Rust library crates.

```text
apps/
  skarn-gpui/          Native GPUI dual-window shell (AgentsWindow + EditorWindow)
crates/
  skarn-core/          Ropey text buffer, positions, and core error/path primitives
  skarn-fs/            Gitignore-aware file tree, fuzzy finder, and workspace search
  skarn-lsp/           Async LSP actor client (Rust & TypeScript)
  skarn-git/           Vendored libgit2 (git2) status, diffs, branches, and staging
  skarn-ai/            BYOK streaming client, agent turn loop, compaction, and catalogs
  skarn-decision/      Deterministic decision FSM, risk gating, CAS checkpoints, and rules
  skarn-workflow/      Sandboxed JS workflow runner with phase/token/cost accounting
  skarn-protocol/      Versioned backend DTOs and command/event contracts
  skarn-settings/      Config persistence and Windows Credential Manager keyring store
  skarn-runtime/       Shell-agnostic runtime host powering skarn-gpui
assets/
  brand/               Master Split Hexagonal Mineral Monolith SVGs and wordmarks
  icons/               Generated multi-resolution skarn.ico and Inno Setup wizard BMPs
installer/             Inno Setup script (skarn.iss) and CRT staging batch scripts
packaging/linux/       Linux .tar.gz / .deb packaging scripts and XDG desktop entry
scripts/               Release metadata and CI validation helpers
```

---

## Local Development

**Requirements:** Windows 10/11 (x64), Rust stable (`MSVC` toolchain pinned in [rust-toolchain.toml](rust-toolchain.toml)), Node.js (for hygiene/brand gates), and Inno Setup 6.3+ (optional, for installer packaging).

```powershell
# Run in debug/release
cargo run -p skarn-gpui --locked
cargo build --release -p skarn-gpui --locked

# Low-RAM verification gates (-j 2)
cargo deny check
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --target-dir target -j 2 -- -D warnings
cargo test -p skarn-gpui --locked --target-dir target -j 2
node .agents/skills/skarn-decision-invariants/scripts/check-decision-hygiene.mjs
node .agents/skills/skarn-supply-chain-gate/scripts/check-legacy-refs.mjs --strict
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for branch conventions, Conventional Commits, and Studio v3 Craft rules.

---

## Roadmap

| Release | Focus |
|---|---|
| **`v0.2.0`** | **Coding Planes, Worktrees & Minisign Updater (current)**: `ExecutionPlane` / `PlaneRegistry` / `NativeSkarnPlane`, `ExternalCliPlane` (`Claude Agent`), `CodexAppServerPlane` (`codex app-server`), `AcpPlane` (`Antigravity`, `Gemini CLI`, & custom ACP), opt-in per-session Git worktrees, Usage HUD, cold-start launch emblems, one-click CLI plane updater, branded two-panel plane/model switcher, Minisign Ed25519 verified in-app updater, WCAG 2.1 AA design system polish, and `.skarn` workspace path migration |
| **`v0.2.1`** | **Verification & Terminal Polish**: raw PTY toggle, turn checkpoints UI, and LSP closed-loop verification |

---

## Code signing policy

Skarn's application to the SignPath Foundation for free open-source Windows Authenticode code signing is currently **pending** (Authenticode remains log-only with `REQUIRE_AUTHENTICODE = false`). The in-app updater is **enabled** (`UPDATES_ENABLED = true`) and enforces fail-closed **Minisign (Ed25519)** verification over `SHA256SUMS.txt.minisig` before any update is installed. Manual Windows installers should also be verified via the published `.sha256` checksums above.

See [CODE_SIGNING.md](CODE_SIGNING.md) for the full code-signing policy, artifact scope, team roles, privacy/network disclosure, and reporting process.

## Privacy & License

Provider API keys live exclusively in Windows Credential Manager (`skarn-ide`) and are scrubbed from logs, transcripts, and telemetry events. Workspace `local-only` mode blocks outbound cloud inference at the orchestrator boundary.

Licensed under the [MIT License](LICENSE).
