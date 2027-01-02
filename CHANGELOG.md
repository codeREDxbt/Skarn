# Changelog

All notable changes to Skarn are documented here. This project follows
[Keep a Changelog](https://keepachangelog.com/) and semantic versioning.

## [Unreleased]

## [0.2.3] - 2027-01-02

Pure repository hygiene, structural refactoring, and production audit release
(no new end-user features).
[Compare v0.2.2 with v0.2.3](https://github.com/codeREDxbt/Skarn/compare/v0.2.2...v0.2.3) · [Published downloads](https://github.com/codeREDxbt/Skarn/releases/latest)

### Changed

- **Phase 1–2 Spec Pack & Mechanical CI Gates (`#72`, `#73`)**: Added the
  `v0.2.3` repository spec pack and mechanical release/file-size CI gates
  (`scripts/check-file-sizes.mjs`, `scripts/check-release-metadata.ps1`).
- **Phase 3A Monolith Splits (`#74`–`#76`, `#79`–`#82`, `#84`, `#88`–`#90`, `#92`–`#94`, `#96`–`#98`)**:
  Split oversized modules across `apps/skarn-gpui` and workspace crates
  (composer, `settings_modal`, `markdown`, `transcript`, `runtime_bridge`,
  `state`, `sessions`, `skarn-protocol`, `skarn-ai`, and medium modules) to
  clear all file-size ratchet overrides (`0` remaining).
- **Phase 4 Naming & ID Unification (`#106`)**: Unified GPUI element IDs and
  copy (`178 -> 0` retired hits) and hard-gated `--check-v023-naming` in CI.
- **Phase 5 Dependency Cleanup**: Removed unused `OFL-1.1` / `Ubuntu-font-1.0`
  license allowances and stale `egui`/`ab_glyph`/`epaint_default_fonts`
  comments from `deny.toml`, and unified `sha2` to workspace `0.11` (switching
  `crates/skarn-workflow/Cargo.toml` to `sha2.workspace = true` to remove the
  duplicate `sha2 0.10.9` entry from `Cargo.lock`).

### Fixed

- **Phase 3B Deep Audits & Hygiene Factory (`#77`, `#84`–`#86`, `#99`, `#100`, `#102`–`#105`)**:
  Added `scripts/check-rust-hygiene.mjs` (enforcing `include!` bans,
  zero-`gpui`-in-`crates/*`, and the `#[allow]` ratchet burned down from
  `113 -> 18`), eliminated the Codex usage refresh self-deadlock (`#77`), and
  landed concurrency, ConPTY, terminal generation-guard, handoff lock-order,
  durability logging, SSRF, per-event SSE buffering, UI-thread offloading, and
  G5 stabilization fixes.
- **Transitive Security Updates (`#87`)**: Updated `zbus` and `zgvariant` in
  `Cargo.lock` to resolve `RUSTSEC-2026-0751` and `RUSTSEC-2026-0752`.

## [0.2.2] - 2026-12-31

This patch adds general file attachments to the composer and delivers media/file
preview, transcript, editor window, session deletion, updater, and runtime
fixes alongside opt-in performance instrumentation.
[Compare v0.2.1 with v0.2.2](https://github.com/codeREDxbt/Skarn/compare/v0.2.1...v0.2.2) · [Published downloads](https://github.com/codeREDxbt/Skarn/releases/latest)

### Added

- **General File Attachments in Composer**: Added metadata-only drop, paste, and
  file-picker attachment support for PDF, DOCX/DOC, TXT, MD, CSV, JSON, and
  source code files alongside raster images via `skarn_protocol::AttachmentKindDto::File`
  (`apps/skarn-gpui/src/file_attachments.rs`). Inside-workspace files retain
  strict workspace-relative `WorkspacePath` values while external files pass
  their normalized path in `AttachmentDto::label`.
- **Opt-In Performance Instrumentation**: Added zero-overhead opt-in
  `SKARN_PERF_LOG=1` instrumentation and stress benchmarks in
  `apps/skarn-gpui/src/perf.rs`.

### Fixed

- **Legacy Session Deletion Tombstoning**: Tombstoned deleted legacy sessions
  in `crates/skarn-ai/src/agent/session.rs` so removed sessions do not reappear
  on reload.
- **Media, File Preview & Desktop UI**: Updated media/file preview handling
  (`apps/skarn-gpui/src/media_preview.rs`, `file_preview_pane.rs`,
  `image_preview_window.rs`), editor window (`editor_window.rs`), markdown
  rendering (`markdown.rs`), transcript (`transcript.rs`), sidebar
  (`sidebar.rs`), settings modal (`settings_modal.rs`), stream pacer
  (`stream_pacer.rs`), and updater (`updates.rs`,
  `crates/skarn-ai/src/updates.rs`).
- **Runtime & External Plane Hardening**: Fixed runtime event/session/state
  handling, crash logging, CLI process handling, ACP plane, and Codex plane
  paths (`crates/skarn-runtime/src/{acp_plane,cli_process,codex_plane,crash_log,events,sessions,state}.rs`).

## [0.2.1] - 2026-12-31

This patch improves first-run setup, agent controls and Linux responsiveness.
[Compare v0.2.0 with v0.2.1](https://github.com/codeREDxbt/Skarn/compare/v0.2.0...v0.2.1) · [Published downloads](https://github.com/codeREDxbt/Skarn/releases/latest)

### Added

- **Claude & Codex Reasoning Effort Controls (`#67`)**: Added discovery,
  forwarding, and reconciliation for reasoning-effort modes across Claude Agent
  and Codex execution planes.
- **Responsive Overview & ACP `/swarm` Inspector (`#67`)**: Added a responsive
  top-right Overview panel, live ACP swarm subagent inspector, and tighter
  model-popover dismissal.

### Fixed

- **Wayland Main-Thread ANR Elimination (`#67`)**: Offloaded
  `runtime.api_key_status()` (OS keyring / D-Bus Secret Service) from startup
  and `refresh_runtime_caches()` onto `background_executor()` with in-flight
  deduplication, moved `install_verified_update()` (`pkexec` / `tar`) out of
  `this.update(cx, ...)`, and memoized `current_linux_install_kind()` with
  `OnceLock`.
- **Linux Agent Shell & Issues `#57`–`#63` (`#65`, `#67`)**: Switched the agent
  bash tool to a POSIX shell on Unix (#57 — thanks @Vic-41148!), and resolved
  Linux/cross-platform desktop integration, compaction, updater, and runtime
  issues `#58`–`#63` alongside idle/launch cleanup hardening.
- **First-Run Multi-Plane & Popover UX (`#67`)**: Fixed external-plane
  readiness, model auto-switch, folderless permissions/terminal handling,
  popover interactions, and instant thinking feedback.
- **Security Policy Accuracy (`#64`)**: Updated `SECURITY.md` to accurately
  document OS keyring primary storage alongside the `.api_key` plaintext
  fallback (`crates/skarn-settings/src/keyring.rs`) and `brave_search_api_key`
  (`crates/skarn-settings/src/settings.rs`).
- **CI Determinism (`#67`)**: Fixed a race condition in
  `plane_installer::tests::uninstall_command_removes_custom_dir_even_in_local_only_and_clears_state`
  and isolated the right-inspector slide test from spawning a live OS PTY
  reader thread inside `gpui_scheduler::TestScheduler`.

## [0.2.0] - 2026-12-30

Multi-plane coding-agent release covering PRs #26–#55 (`Skarn-Setup-0.2.0.exe`,
`skarn-0.2.0-x86_64-linux.tar.gz`, and `skarn_0.2.0_amd64.deb`). Separate
`Skarn — Agents` and `Skarn — Editor` windows are preserved, and the in-app
updater is enabled (`UPDATES_ENABLED = true`) with fail-closed Minisign Ed25519
signature verification over `SHA256SUMS.txt.minisig` (Windows Authenticode
remains log-only while SignPath Foundation approval is pending).

### Added

- **Execution Plane Architecture (`d11cf57`, `34c0e51`, #26, #27)**: Introduced the
  `ExecutionPlane` trait, `PlaneRegistry`, and `NativeSkarnPlane` in
  `crates/skarn-runtime/src/plane.rs`, persisting `plane_id` on durable
  sessions with backward-compatible defaulting to the native Skarn plane.
- **Opt-In Per-Session Git Worktrees (`4f1048f`, #28)**: Added
  `WorktreeManager` (`crates/skarn-git/src/worktree.rs`) and effective
  workspace routing so sessions can opt into isolated Git worktrees without
  disturbing the primary checkout. Legacy sessions default cleanly to direct
  workspace mode.
- **External CLI, Codex App-Server & ACP Planes (`47f9357`, #29)**: Added
  `ExternalCliPlane` for `Claude Agent`, `CodexAppServerPlane` for
  `codex app-server`, and `AcpPlane` for `Antigravity` (`agy acp`),
  `Gemini CLI` (`gemini --acp`), and custom ACP planes in `skarn-runtime` with
  ToS-compliant stdio harnesses and end-to-end tests. All external planes rely
  on native CLI authentication with zero credential proxying.
- **Composer Workspace HUD & Active Task Peak (`d7d500d`, #30)**: Added the
  Composer Workspace HUD plane/worktree switcher and Active Task Peak popover
  in `apps/skarn-gpui`, preserving `0 idle` draw at rest.
- **Usage HUD (`2fe7c13`, #33)**: Added 5-hour and weekly remaining usage
  windows for Codex, Claude Agent, and Antigravity in the Composer Workspace HUD
  with a `<= 20%` progressive pill indicator.
- **Cold-Start Launch Emblems (`6dba8df`, #34)**: Added `Launching` lifecycle
  tracking and pure-GPUI per-agent `AgentLaunchEmblem` animations with
  `reduce_motion` support and strict `0 idle` GPU telemetry.
- **CLI Plane Updater (`9a9bb76`, #35 / #36)**: Added startup CLI version
  checks and one-click in-app vendor CLI updaters (`agy`, `codex`, `claude`,
  and verified `gemini`).
- **Minisign Ed25519 Verified In-App Updater (`6b094c1`, #37)**: Enabled
  (`UPDATES_ENABLED = true`) with fail-closed `SHA256SUMS.txt.minisig` +
  `tag:`/`repo:` trusted-comment verification, live download progress,
  Windows/Linux install handoff, and an isolated `sign-release` GitHub
  Environment workflow.
- **Branded Two-Panel Plane & Model Switcher (`a9ff3c8`, #38)**: Added a
  zero-pill composer trigger, Level 1 (`Plane & Provider`) / Level 2 (`Models`
  with `>10` quick search and inline `Thinking Effort`), 24 bundled official
  64×64 PNG company logos (`@lobehub/icons-static-png`, light/dark monochrome
  pairs, `THIRD_PARTY_NOTICES.md`), atomic plane+model switching, and
  model/effort forwarding in `cli_plane`, `codex_plane`, and `acp_plane`.
- **Isolated Antigravity (`agy`) Coding Plane & In-UI OAuth (`b17b3fd`, `c8afaf1`, #50, #51)**:
  Added file-backed profile isolation, native in-UI OAuth code sign-in
  (`cx.open_url` + inline paste box) with zero terminal handoff, safe plane
  uninstall, and live plane auth/model discovery with one-click installation
  and a responsive Settings modal (`5d4f0ee`, #47).
- **Isolated Quota Meters & Event-Driven Refresh (`c8afaf1`, #51)**: Added the
  live isolated `usage-home` quota bridge with relative reset countdowns
  (`resets in Xh Ym / Xd Yh`) and event-driven, zero-polling usage refresh on
  popover open (when stale) and post-turn completion (with cooldown and
  in-flight deduplication) across Antigravity and Codex.
- **Native ACP `/` Slash-Command Discovery (`c8afaf1`, #51)**: Added
  `available_commands_update` discovery, verbatim pass-through, and smooth
  keyboard/mouse-down popup navigation for ACP execution planes.
- **Empty-Chat Plane Persistence & Switcher UX (`c8afaf1`, #51)**: Added
  empty-chat execution plane switching and persistence, single-source-of-truth
  plane sync across Settings and Composer, the active plane brand icon on the
  composer pill, and transient `"Loaded N models"` notices.
- **Sent Prompt Editing & Follow-Up Queue (`39bdb83`, `c8afaf1`, #49, #51)**:
  Added a sent user prompt `Edit` button with conversation-only rewind,
  lossless draft restore, and external-plane session reset, plus a lossless
  per-session follow-up prompt queue with reply-aware steering.
- **Review / Auto / Autopilot Decision Modes (`a08498a`, #48)**: Replaced
  legacy approval modes with zero-emoji `Review`, `Auto`, and unrestricted
  `Autopilot` modes with risk-reason explanations.
- **Startup Mode & Workspace Settings (`0a2d1b3`, `c8afaf1`, #45, #51)**: Added
  Settings coding planes & Overview panel, restored 120 FPS performance and
  Markdown readability, and restored `Startup mode` (`Agent only`,
  `Editor only`, `Both`) in `Settings -> Workspace`.

### Fixed

- **Claude Agent Piped `stdin` Prompt Delivery (`39f0ca8`, #31)**: Delivered
  `Claude Agent` prompts over piped `stdin` instead of command-line `argv` so
  multiline and large prompts and Windows `.cmd` shims work reliably.
- **Inline Launch Status & Transcript Tool-Row Truncation (`c8afaf1`, #51)**:
  Replaced the heavy launch status box with a borderless inline launch status
  row (removing duplicate status text) and enforced strict single-line flex
  truncation across transcript tool-call, subagent, and `Working` header rows.
- **Dependency Yank Fix (`d8f552d`, #53)**: Bumped yanked transitive
  `field-offset` to `0.3.8` in `Cargo.lock` and removed the stale
  `RUSTSEC-2026-0724` ignore entry from `deny.toml`.
- **Linux Security Advisory Lockfile Refresh (`c8afaf1`, #51)**: Updated
  transitive `zbus` (`5.19.2`, `6.11.0`) and `zvariant` (`5.15.2`) entries in
  `Cargo.lock` to resolve `RUSTSEC-2026-0740` and `RUSTSEC-2026-0741`, and
  made `level2_aligns_to_top_and_setup_in_settings_opens_target_plane`
  deterministic under Linux's strict headless test scheduler.
- **Root Cleanup & License Update (`aaa118e`, `a107d24`, #39, #41)**: Removed
  stale root scratch/launcher files (`launch-skarn.bat`, `progress.md`), moved
  `start.bat` to `scripts/start.bat`, and updated the copyright holder in
  `LICENSE`.

### Changed

- **`.selora` → `.skarn` Workspace Path Migration (#32)**: Routed all new
  workspace writes for durable agent sessions and workflow runs strictly to
  `.skarn/agent-sessions`, `.skarn/workflow-runs`, and `.skarn/.gitignore`,
  while retaining non-destructive read-only fallback for existing legacy
  `.selora/` workspace directories (with primary `.skarn/` shadowing and unit
  tests covering both paths). Added `/.skarn/` and `**/.skarn/workflow-runs/`
  to `.gitignore` alongside existing legacy ignores.
- **Design System & Craft Overhaul (`48b49b5`, `157f0c7`, `bdb1490`, #40–#42)**:
  Enforced WCAG 2.1 AA contrast across Basalt Dark, Alabaster Daylight, and
  Cordierite Galaxy; unified `SPACE_*`, `TYPE_*` (`>= 10px`), `LH_*`, `ICON_*`,
  `CONTROL_H_*`, and concentric `RADIUS_*` tokens; standardized `1.5px` icons
  and `tabular_nums()` mono metrics; refined single-sided `grid_minor` seams,
  collapsed double headers, unified matte popovers, nine-state controls, full
  tooltips, narrow-width text-collapse protection (fixing the Linux
  `"No project open"` wrap bug), background Git worktree creation, and
  `0 idle` / `reduce_motion` hardening.

## [0.1.3] - 2026-12-27

First dual-OS Windows (`x86_64`) + Linux (`x86_64`) release covering PRs #10–#25
(`Skarn-Setup-0.1.3.exe`, `skarn-0.1.3-x86_64-linux.tar.gz`, and
`skarn_0.1.3_amd64.deb`). Auto-update checks remain disabled
(`UPDATES_ENABLED = false`) pending SignPath Foundation code signing.

### Added

- **Linux (`x86_64`) Support & Packaging (`a6af2db`, `f16251c`, #18, #19)**:
  Enabled native GPUI Wayland + X11 rendering, Unix PTY interactive terminal
  (`$SHELL` fallback with clean process-group teardown), XDG Base Directory
  paths, case-sensitive project keys, calm non-Windows localhost preview
  (`xdg-open`), mandatory `Rust GPUI (Linux)` CI gate, and `ubuntu-22.04`
  (glibc 2.35) `.tar.gz` (with rootless `install.sh` / `--uninstall`) and
  `.deb` packages with unified `SHA256SUMS.txt`.
- **120 FPS Motion Engine & Liquid Ink Streaming (`5c4204f`, `1b9e419`, #20, #22)**:
  Added a zero-dependency critically damped spring motion engine
  (`apps/skarn-gpui/src/ui/motion.rs`) honoring `reduce_motion` with `0 idle`
  draw at rest, word-boundary adaptive stream pacing with `280ms` feathered
  alpha reveal (`stream_pacer.rs`), symmetric zero-reflow Left Sidebar and
  Right Inspector spring transitions, smooth discrete mouse-wheel scrolling,
  and opt-in `Ctrl+K -> Toggle Frame Timing HUD`.
- **Studio v3 Calm Canvas & Editorial Typography (`4b5876e`, `c1391ed`, `9920172`, `01b3b94`, `9165dc1`, `1b9e419`, `40c54f8`, #13–#16, #21–#23)**:
  Borderless open-canvas work/tool rows, 2-state `Collapsed <-> Expanded`
  thinking with a `320px` bounded expanded well, auto-clamped long user
  prompts (`Show full message` / `Show less`), quiet active-status luminance
  sweep, editorial `Schibsted Grotesk` + `CommitMono` reading scale with
  rounded matte inline-code pills, grouped tool rows, turn checkpoint cards
  with safe `Undo`, inline `FilePreviewPaneView`, inline composer recovery
  bars, context budget popover, actionable `Changes` commit footer,
  auto-titled sidebar with active-runs radar, searchable models, quiet trust
  chrome, fresh-launch Right Inspector closed by default, and Right Inspector
  `Terminal` tab (``Ctrl+` `` + Command Palette sync).
- **Unified Transcript Message Actions (`77583f6`, #25)**: Added a borderless
  Studio v3 action strip on settled/failed assistant responses (`Copy`, `Reply`,
  `Retry`) and unified user `Copy` (`1500ms` `Copied` feedback, full un-clamped
  user prompts and multi-block assistant Markdown, `0 idle` frames), quoted
  reply pill in the Composer with `×`/`Escape`/session-switch dismissal and
  bounded Markdown quote formatting, and safe non-destructive `Retry` blocked
  during active streams while preserving `FollowMode::Tail`.

### Fixed

- **Windows ConPTY & Terminal Fallback (`01b3b94`, #16)**: Fixed Windows
  ConPTY DSR/DA handshake and `cmd.exe` shell fallback so the embedded
  terminal boots reliably.
- **Scroll Re-Entrancy & Bottom-Sentinel Wheel Lockup (`ca9eb5d`, `9165dc1`, #17, #21)**:
  Deferred `FollowMode::Tail` re-engage out of `ListState::set_scroll_handler`
  to eliminate the `RefCell already borrowed` crash (`0xc0000409`), and
  detached `ListAlignment::Bottom`'s bottom sentinel cleanly on upward wheel
  scroll.
- **Post-Stream UTF-8 Tail-Fade Safety (`1b9e419`, #22)**: Clamped tail-fade
  spans strictly to valid UTF-8 char boundaries to prevent `invalid text run`
  panics.

### Documentation

- **Signing Policy, Code of Conduct & Screenshots (`931ffd0`, `eac4195`, `7352e7e`, #10–#12)**:
  Added Basalt Dark screenshots, updated release references, and published
  `CODE_SIGNING.md` (SignPath Foundation policy) and `CODE_OF_CONDUCT.md`.

## [0.1.2] - 2026-12-26

Native GPUI workstation polish release covering PRs #6, #7, and #8
(`Skarn.exe` / `Skarn-Setup-0.1.2.exe`). Auto-update checks remain disabled
(`UPDATES_ENABLED = false`) pending release signing configuration.

### Added

- **Resizable Docked Right Inspector (`1b72b00`, #7)**: Added drag-to-resize on
  the docked Right Inspector (`6px` resize rail, `300px` min, sidebar-aware
  `360px` composer floor, double-click reset to `380px`, mouse-up-only width
  persistence, zero transcript rebuilds during drags).
- **One-Click Expand / Restore Pane Toggle (`1b72b00`, #7)**: Added an Expand /
  Restore toggle (`StudioIcon::Maximize2` / `Minimize2`) widening the inspector
  up to `68%` of viewport while protecting the `360px` composer floor.
- **Horizontally Scrollable GFM Markdown Tables (`1b72b00`, #7)**: Added
  horizontally scrollable GFM Markdown tables (`96px`/`140px`/`220px`
  content-aware column floors with `.restrict_scroll_to_axis()`), eliminating
  mid-word cell shattering in narrow inspector previews.

### Fixed

- **Partial-Turn Tool History Preservation (`12bcd08`, #6)**: Preserved
  completed `(assistant tool_calls, tool_results)` pairs on
  partial/capped/cancelled turns via `sanitize_tool_call_pairs` and
  boundary-aware `conversation_tail_slice`, eliminating turn-cap amnesia on
  `continue` while keeping provider wire history orphan-free.
- **Stable Live Thinking Tail Across Tool Boundaries (`12bcd08`, #6)**:
  Stabilized `live-thinking-tail-well` across tool-step boundaries by routing
  short pre-tool transitional narration into `interim_narrations` / live tail
  entries, eliminating transient white-prose flashes and ~70px vertical bounce.

### Documentation

- **GPUI Workstation Spec Alignment (`3b3d29e`, #8)**: Aligned
  `docs/SKARN_REDESIGN_SPEC.md` and `docs/SKARN_FRONTEND_EVAL_SPEC.md` to the
  pure-Rust `gpui 0.3.0` workstation and 118-test headless evaluation harness.

## [0.1.1] - 2026-12-25

Native GPUI polish, virtualized streaming, rich composer ergonomics, brand
refinements, harness reliability, and Windows packaging/release hygiene update
(`Skarn.exe` / `Skarn-Setup-0.1.1.exe`). Auto-update checks remain disabled
(`UPDATES_ENABLED = false`) pending release signing configuration.

### Added

- **Per-Block Virtualized Streaming (`68b3af3`, `45db50f`, `fa48f94`, `4ab57e1`, `03908aa`)**:
  Added `FollowMode::Tail` anchoring, 50ms coalesced streaming with pending
  delta preservation and observer guards, `MarkdownBlockCache` block
  memoization, clickable wrapped workspace file chips, and a 3-state live
  thinking toggle.
- **Smart Rich Composer (`68b3af3`)**: Added live Markdown styling,
  auto-fencing with 1-keystroke `Ctrl+Z` revert, and large-paste snippet chips.
- **Native Multi-Block Text Selection (`03908aa`)**: Added native multi-block
  I-Beam text selection with clipboard copy across live streaming output.
- **Composer Workspace HUD & Active Task Peek (`03908aa`, `7011010`)**: Added
  the Composer Workspace HUD and Active Task Peek popovers (V1) alongside an
  auto-opening animated Tasks inspector tab.
- **Split Hexagonal Mineral Monolith Brand & Indicator (`b0b8ab4`)**: Added the
  Split Hexagonal Mineral Monolith brand mark (SVG/PNG/ICO/BMP assets) and the
  pure-GPUI vector Cleavage Shear thinking indicator (`MonolithIndicator`).
- **Workspace Lifecycle & Right Inspector (`be7ed35`)**: Added Scratch mode,
  verbatim `\\?\` path cleanup, and a multi-tab Right Inspector with live
  subagent observability.
- **Turn Summary, Context Telemetry & Auto-Titling (`cbe5bbb`)**: Grouped tool
  activity into a single `TurnWorkSummary`, added live context telemetry, and
  enabled instant session auto-titling.
- **Image Attachments & Preview Window (`599ec83`)**: Added image attachments,
  `BMP -> PNG` clipboard paste conversion, model vision gating, and a frameless
  `ImagePreviewWindow`.
- **Plan Mode, Command Palette & Search (`69044f9`)**: Added `Shift+Tab` Plan
  Mode with `PlanCard` approval flow, inline file-change strip, `Ctrl+K`
  Command Palette, mid-flight steering, and `Ctrl+F` transcript search.
- **Trust Gate, Permission Modes & QuestionCard (`fb5627f`)**: Added workspace
  trust gating, composer permission modes (`Read-Only` / `Ask` / `Accept Edits`
  / `Turbo`), and interactive `QuestionCard` prompts.
- **Preview | Diff Pane & Context Menus (`0f29113`)**: Added readable
  `Preview | Diff` file pane switching and universal right-click context menus.

### Fixed

- **Settings & Primitive Zero-Overflow Hardening (`0f29113`, `68b3af3`)**:
  Hardened Settings layouts, composer/input fields, and shared UI primitives
  for zero overflow across all 3 mineral themes.
- **Harness SSE & Final-Answer Visibility (`bec2c7c`)**: Hardened SSE tool
  assembly, decoupled interactive user questions from blocking turns, and kept
  final answers visible.
- **Streaming Stability & Scroll Wobble (`45db50f`, `fa48f94`)**: Eliminated
  coalesced streaming stalls and thinking/streaming scroll wobble, and fixed
  turn timer accounting.
- **Windows Console Flash Suppression (`1f7bd23`)**: Applied
  `CREATE_NO_WINDOW` across background child processes on Windows, and moved
  the guard directly into `skarn-lsp`'s `launch_command` during the release
  subprocess audit.
- **Dependency Security Fix (`RUSTSEC-2026-0706`)**: Upgraded `git2` from
  `0.21.0` to `0.22.0` to resolve the unsound advisory in
  `DiffBinaryFile::data()`.
- **Scroll Isolation, Turbo Bash Classification & Approval/Tail Reliability**:
  Isolated scroll-wheel events across modals, popovers, menus, side panes, and
  overlays, classified safe read-only/compound `bash` commands (including
  `2>&1` merges) as `LowRisk` under `Turbo` while keeping workflow agents
  gated, prevented stale/resolved approval cards from resurrecting, kept
  transcript scroll detached during live streaming, and fixed Active Task
  Mini-Popover row clipping.

### Changed

- **Windows Packaging & Release Hygiene (`installer/skarn.iss`, `apps/skarn-gpui/build.rs`)**:
  Embedded Windows `VERSIONINFO` metadata (`FileVersion`, `ProductVersion`,
  `ProductName = "Skarn Studio"`, `FileDescription = "Skarn Studio"`,
  `OriginalFilename = "Skarn.exe"`) sourced from `CARGO_PKG_VERSION`, and added
  `{app}\skarn-gpui.exe` and `{app}\skarn-gpui.exe.sha256` to `[InstallDelete]`
  to clean up stale filenames on upgrade.
- **Release Workflow Action Hygiene (`7a03d2a`)**: Updated `actions/checkout`,
  `Swatinem/rust-cache`, and `actions/upload-artifact` in
  `.github/workflows/release.yml` to Node 24-compatible versions matching
  `ci.yml` and `build-preview.yml` (`@v6`, `@v2`, `@v7`).

## [0.1.0] - 2026-12-19

First native **GPUI** release of Skarn. Resets the version line to `0.1.0` for the
pure-Rust GPUI desktop era (`Skarn.exe` / `Skarn-Setup-0.1.0.exe`). Legacy Tauri
releases remain archived below.

### Added

- **Native GPUI Desktop Cutover (`apps/skarn-gpui`)**: Promoted the pure-Rust GPUI
  dual-window shell (`AgentsWindow` + `EditorWindow`) as Skarn's sole desktop
  application, with embedded `Schibsted Grotesk` and `CommitMono` fonts,
  monochrome Studio v3 icons, and native Windows icon resources.
- **Native Auto-Updater (`apps/skarn-gpui/src/updates.rs`)**: Added Settings ->
  Updates with `CommitMono` version display, startup update check preference in
  `gpui-preferences.json`, non-intrusive update toast, strict `local_only`
  network block, SHA-256 + Authenticode verification, and legacy Tauri release
  filtering.
- **Native Inno Setup Packaging**: Packages `skarn-gpui.exe` as `Skarn.exe` with
  the stable `AppId` for in-place upgrades, Start Menu + optional Desktop
  shortcuts, `AppUserModelID`, and zero WebView2 bootstrapper requirement.

### Removed

- Retired `apps/skarn-desktop` (Tauri v2 shell, React/Vite frontend, and mandatory
  WebView2 runtime bootstrapper).

---

## Archived Legacy Tauri Releases

## [1.0.1] - 2026-12-11

### Added

- **Standalone Peer Agents Window**: Decoupled the Agents Window (`?surface=agents`) from the Code Editor window lifecycle so closing the Editor no longer terminates the Agents window, with 1-click **Open Editor** and **Open in Editor** launch across headers, diffs, and file previews.
- **Startup Surface & Tray Persistence**: Added configurable **Startup Surface** (`Agents Window`, `Code Editor`, `Restore Last`), `--agents` and `--editor` CLI launch flags, and optional **Keep Skarn running in system tray** persistence.
- **Claude Code-Style Context Window Indicator**: Added `ContextWindowUsageDto` backend telemetry projection (actual provider token counts, post-compaction resets, and mid-session model switch recalculation) plus a Studio v3 radial ring indicator and breakdown popover with 1-click **Compact context** in the composer footer.
- **Anti-Slop Smooth Streaming Engine**: Added adaptive `requestAnimationFrame` token smoothing, block-memoized Markdown rendering with balanced unclosed 3/4-backtick fences, and non-hijacking sticky-bottom auto-scroll with **Jump to latest** across Editor and Agents surfaces.
- **Bundled Desktop & Tray PNG Icons**: Added crisp `32x32.png`, `128x128.png`, and `icon.png` desktop/tray icon assets alongside `icon.ico`.

### Changed

- **Left-Rail Project Switcher & Sessions Header**: Fixed narrow-sidebar clipping by portaling and viewport-clamping `ProjectSwitcherPopover` (`>= 8px` edge inset, upward auto-flip) and separating the `Sessions` + truncated branch badge row from the full-width project selector.
- **Studio v3 Subview Polish**: Polished layout, mineral tokens, concentric radii, and standalone behavior across the `Customizations` and `Automations` views.
- **Release Workflow**: Migrated GitHub release asset uploads in CI to native `gh release` CLI commands.

## [1.0.0] - 2026-11-26

### Changed

- Renamed from Selora IDE to Skarn (`app.skarn.desktop`, `Skarn-Setup-1.0.0.exe`).
- Migrated settings storage (`%APPDATA%\skarn` with read-only fallback and
  `"selora"` JSON root alias), Windows Credential Manager service
  (`skarn-ide`), `SKARN_*` environment variables (with `SELORA_*` fallback),
  `skarn-dark` theme ID, `localStorage` keys, and cross-process IPC channels.
- Hardened credential migration with read-back verification and explicit keyring
  error surfacing in the status bar and Connect modal.

## [legacy-0.1.0] - 2026-10-29

Public Windows release. The installer is `Selora-IDE-Setup-0.1.0.exe`, published
at <https://github.com/ToxicAngelX/Selora-IDE/releases/latest>.

### Added

- Editor: CodeMirror 6 with multi-file tabs, dirty-state indicators, save, Auto
  Save, breadcrumbs, a minimap, configurable font size, tab size, and word wrap.
- Syntax highlighting for Rust, JavaScript, TypeScript, JSX/TSX, CSS, JSON, and
  Markdown.
- Editor find and replace with match navigation and Replace All.
- Workspace explorer: create files and folders, rename, and permanently delete
  entries. Delete does not use the Recycle Bin.
- Workspace search with case-sensitive, whole-word, and regular-expression
  options; results open at the matching line.
- Command palette, File/Edit/View/Help menus, editor tab context menus, and a
  searchable keyboard shortcut reference.
- Session restore for open files in a workspace. Unsaved contents are not
  restored.
- Terminal: embedded ConPTY tabs with PowerShell 7 or Windows PowerShell, starting
  in the workspace root. Copy and paste work, and file paths in output open in the
  editor.
- Git: stage, unstage, discard, and commit; create, switch, merge, and delete
  branches; fetch, pull, and push; save, apply, pop, and drop stashes; browse
  commit history and details; view unified or split diffs; resolve conflicts with
  Ours or Theirs.
- Agent workbench: multi-session chat with persisted transcripts, session
  switching, and Ask, Agent, and Plan permission modes.
- Approval cards for file changes, commands, plans, and workflow scripts, with
  unified or split diff views.
- Plan cards, live todos, reasoning details, markdown replies, syntax-highlighted
  code blocks, copy, retry, prompt rewind/edit, and drag-and-drop workspace file
  attachments.
- Subagent sessions with live transcripts and artifacts. Running children appear
  as clickable pets in the title bar.
- Workflows: multi-phase agent scripts with named agents, per-step status,
  approvals, artifacts, a run log, token and cost accounting, and Stop and Resume
  controls. Resume warns when earlier side effects may exist.
- Language intelligence for Rust and TypeScript through language servers: hover,
  go-to-definition, and completion.
- Diagnostics inline in the editor and in the Problems panel, with severity and
  text filters and click-to-open.
- Settings for AI Gateway, Editor, Theme, and Keybindings.
- Themes: Selora Cosmic Dark, Selora Moonlight Light, and System.
- Reduced motion, automatic update checks, editor preferences, LSP restart
  controls, and four rebindable shortcuts with conflict warnings.
- Provider presets for the Selora gateway, Anthropic, OpenAI, DeepSeek,
  OpenRouter, GLM, Ollama, and custom OpenAI-compatible gateways.
- In-app update checks against GitHub Releases, with installer download and
  signature verification.
- Per-user Windows installer that does not require administrator access and
  installs WebView2 when it is missing.
- Provider credentials are stored in Windows Credential Manager when available.