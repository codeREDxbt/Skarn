# Changelog

All notable changes to Skarn are documented here. This project follows
[Keep a Changelog](https://keepachangelog.com/) and semantic versioning.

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