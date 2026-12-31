# Skarn Studio — Tactile Workstation & Pure-Rust GPUI Architecture Specification

> **Status:** Living Architecture Specification aligned to `v0.2.0` (`4bbbc05`) — Pure-Rust GPUI (`apps/skarn-gpui` + 10 core crates under `crates/`)
> **Scope:** Standalone Agents Window, Dual-Window Code Editor, Multi-Tab Right Inspector, Settings Workstation, Virtualized Transcript & Rich Composer, Decision/Workflow/Terminal Docks, and Craft Constitution v2 (GPUI Native)
> **Governing Contracts:** [.agents/skills/skarn-craft-constitution/SKILL.md](../.agents/skills/skarn-craft-constitution/SKILL.md), [.agents/skills/skarn-decision-invariants/SKILL.md](../.agents/skills/skarn-decision-invariants/SKILL.md), [.agents/skills/skarn-supply-chain-gate/SKILL.md](../.agents/skills/skarn-supply-chain-gate/SKILL.md), [SKARN_FRONTEND_EVAL_SPEC.md](SKARN_FRONTEND_EVAL_SPEC.md), [SKARN_STAGE3_PLAN.md](SKARN_STAGE3_PLAN.md), [SKARN_STAGE4_PLAN.md](SKARN_STAGE4_PLAN.md)

---

## Executive Baseline & Runtime Architecture (`v0.2.0` / `4bbbc05`)

### Pure-Rust, Single-Process Desktop Shell
- **Sole Desktop UI:** `apps/skarn-gpui` is Skarn's only desktop shell. All retired web-shell and legacy immediate-mode UI targets have been removed from the workspace.
- **Workspace Topology (11 Members):**
  - **Application (`apps/`):** `apps/skarn-gpui` (`gpui = "0.3.0"`, `gpui_platform = "0.3.0"`).
  - **10 Core Crates (`crates/`):** `skarn-core`, `skarn-fs`, `skarn-lsp`, `skarn-git`, `skarn-ai`, `skarn-settings`, `skarn-protocol`, `skarn-workflow`, `skarn-decision`, and `skarn-runtime`.
  - In-process runtime integration runs directly through a single shared `Entity<RuntimeBridge>` (`apps/skarn-gpui/src/runtime_bridge.rs`) wrapping `Arc<SkarnRuntime>`.
- **Footprint & Packaging:**
  - **~80 MB idle RAM** in a single OS process (no Chromium bootstrapper, zero idle browser helper processes).
  - **11.09 MiB Windows installer (`v0.1.3` measured baseline)** via Inno Setup (`installer/skarn.iss`, packaging `skarn-gpui.exe` as `Skarn.exe` with embedded Windows `VERSIONINFO` metadata sourced from `CARGO_PKG_VERSION`), plus Linux `x86_64` `.tar.gz` and `.deb` packages.
- **Lazy On-Demand Live Browser Only:** `wry = "0.58"` is linked strictly as a Windows-only dependency for `apps/skarn-gpui/src/live_browser.rs`. Startup (`Agents`, `Editor`, or `Both`) spawns **zero** browser helper processes. A child `wry::WebView` is attached only when the user explicitly opens Live Browser and is dropped immediately on close.
- **Embedded Brand, Fonts & Icons:**
  - Bundled SIL OFL fonts (`Schibsted Grotesk` + `CommitMono`, 12 `.ttf` files in `apps/skarn-gpui/assets/fonts/`) registered via `theme::register_studio_fonts(cx)`.
  - Split Hexagonal Mineral Monolith brand mark (`StudioIcon::Emblem`) backed by master SVGs in `assets/brand/` (`skarn-mark.svg`, `skarn-mark-16.svg`, `skarn-wordmark-dark.svg`, `skarn-wordmark-light.svg`).
  - **58 monochrome SVGs** embedded and served zero-IO through `StudioAssetSource` in `apps/skarn-gpui/src/ui/icons.rs`, plus **24 bundled 64×64 PNG brand icons** (`@lobehub/icons-static-png` v2.13.0 + `skarn.png`, light/dark polarity pairs) in `apps/skarn-gpui/assets/brands/`.

### Module Inventory (`apps/skarn-gpui/src/`)

| Layer | Modules | Responsibility |
|---|---|---|
| **Foundation & Tokens** | `theme.rs`, `ui/mod.rs`, `ui/primitives.rs`, `ui/icons.rs`, `ui/brand_icon.rs`, `ui/launch_emblem.rs`, `ui/motion.rs`, `ui/context_menu.rs` | Typed 3-theme mineral palettes, embedded fonts, `tabular_nums()`, radii/chrome constants, reusable primitives (`StudioButton`, `StudioCallout`, `StudioToggleRow`, `StudioEmptyState`, `StudioModal`, `StudioPopover`, `StudioTextInput`, `MonolithIndicator`), 58-SVG icon pipeline, 24 bundled brand PNGs, pure-GPUI `AgentLaunchEmblem`, critically damped spring motion engine, viewport-clamped context menus |
| **Window Shells & Bridge** | `main.rs`, `editor_window.rs`, `runtime_bridge.rs`, `toasts.rs`, `updates.rs`, `sound.rs`, `image_attachments.rs`, `perf.rs` | `Skarn — Agents` & `Skarn — Editor` sharing one `Entity<RuntimeBridge>` (`Arc<SkarnRuntime>`), toast queue, Minisign Ed25519 verified GitHub Releases updater (`UPDATES_ENABLED = true`), audio cues, image normalization & cached `RenderImage` pipeline, opt-in frame timing HUD |
| **Navigation & Chrome** | `titlebar.rs`, `sidebar.rs`, `command_palette.rs`, `settings_modal.rs`, `image_preview_window.rs` | Frameless `40px` 3-zone titlebar, `260px` collapsible left rail (`Sessions` \| `Automations`), unified `Ctrl+K` Command Palette, tabbed `Ctrl+,` Settings Workstation modal (`Providers` \| `Workspace` \| `Appearance` \| `Updates`), frameless pop-out screenshot preview window |
| **Agent Surface** | `transcript.rs`, `markdown.rs`, `stream_pacer.rs`, `composer.rs`, `question_card.rs` | Per-block virtualized `ListState` transcript with `FollowMode::Tail`, `50 ms` coalesced streaming + word-boundary liquid ink pacing, native multi-block selection, `MarkdownBlockCache`, 2-state live thinking, sent prompt `Edit` + follow-up queue, scrollable GFM tables, branded two-panel plane & model switcher, rich Markdown composer with Workspace HUD / `5h` & `7d` Quota HUD & Active Task Peek, native ACP `/` slash-command discovery, dedicated `QuestionCard` |
| **Inspector & Preview** | `inspector_pane.rs`, `file_preview_pane.rs`, `diff_view.rs`, `live_browser.rs` | Docked resizable/expandable Right Inspector (`Agents` \| `Tasks` \| `Changes` \| `Files`) with auto-opening animated `Tasks` tab, readable `Preview \| Diff` file preview pane with live refresh, virtualized unified diff viewer, lazy on-demand `wry::WebView` preview |
| **Workbench & Docks** | `explorer_pane.rs`, `git_pane.rs`, `code_editor.rs`, `terminal_pane.rs`, `workflows_pane.rs`, `decisions_pane.rs` | Virtualized file tree & `Ctrl+P` Quick Open, `skarn-git` status/stage/discard/commit pane, `skarn_core::Buffer` (`ropey`) multi-tab native code editor with inline LSP diagnostics, `vt100` 0.18 GPU terminal with mineral ANSI palettes, workflows/automations pane, decisions & guardrails audit trail |

### Verification Baseline (`apps/skarn-gpui`)
- **Test Suite (`apps/skarn-gpui`):** Run `cargo test -p skarn-gpui --bin skarn-gpui --locked --target-dir target` (headless `#[gpui::test]`, unit, and async suites; `v0.1.1` baseline was 118 tests prior to `v0.2.0` plane, HUD, switcher, and polish additions).
- **Repository Gates:** `cargo deny check`, `cargo fmt --all -- --check`, `cargo clippy -j 2` with `-D warnings`, `cargo test -j 2`, `node .agents/skills/skarn-decision-invariants/scripts/check-decision-hygiene.mjs`, `node .agents/skills/skarn-supply-chain-gate/scripts/check-legacy-refs.mjs --strict`, and `scripts/check-release-metadata.ps1 -RequireChangelog`.
- **Design Source Status:** `design/Skarn-Studio-v3.figcraft` exists as a binary archive; the authoritative, machine-verified token contract lives directly in `apps/skarn-gpui/src/theme.rs` and `assets/brand/`.

### Hard Engineering Invariants
1. **Single-Process Shared Runtime:** `AgentsWindow`, `EditorWindow`, and `ImagePreviewWindow` run in one OS process and share a single `Entity<RuntimeBridge>` (`Arc<SkarnRuntime>`). Closing or reopening peer or preview windows never quits the runtime or corrupts sibling state.
2. **Zero Idle Browser Footprint:** Normal boot spawns strictly 1 OS process with zero browser helper processes. `live_browser.rs` instantiates `wry::WebView` solely on explicit user toggle and drops it immediately on close.
3. **Region-Strict Ownership:**
   - **Left Rail (`sidebar.rs`):** `Sessions` \| `Automations` (project-grouped session rows, search, pin/rename/delete).
   - **Editor Left Sidebar (`editor_window.rs`):** `Files` (`explorer_pane.rs`) \| `Changes` (`git_pane.rs`).
   - **Right Inspector (`inspector_pane.rs`):** `Agents` \| `Tasks` \| `Changes` \| `Files` (+ `FilePreviewPaneView` `Preview | Diff`).
   - **Bottom Process Dock (`main.rs` / `runtime_bridge.rs`):** `BottomDockTab::{Terminal, Decisions, Workflows}` (`240px` default, clamped `140..540px`).
   - **Settings (`settings_modal.rs`):** Dedicated modal workstation (`Ctrl+,`), never a narrow sidebar route (`SettingsTab::{Providers, Workspace, Appearance, Updates}`).
4. **Live or Absent Honesty:** Every displayed badge, count, latency, context %, diff stat (`+A -D`), git status, workflow state, or update notice derives strictly from live `RuntimeBridge` DTOs or is omitted. Zero fake metrics or decorative unclickable controls.
5. **Stage 3 & Stage 4 Trust Affordances Intact:**
   - Canonical decision/permission modes (`Review`, `Auto`, `Autopilot`, plus internal `Read-only (Plan)` via `Shift+Tab` in `composer.rs`).
   - Scoped approvals rendered visibly outside collapsed drawers with risk tier, `local_only` policy-blocked state, and persistent grant ceiling awareness.
   - Dedicated `QuestionCard` (`question_card.rs`) for `ask_user_question` — never binary Approve/Deny chrome.
   - `local_only` global + workspace privacy lock enforced at the orchestrator boundary and mirrored in `settings_modal.rs`, `decisions_pane.rs`, and `updates.rs`.
   - BYOK-only credentials via Windows Credential Manager (`skarn-settings::keyring`) — zero preselection bias, zero "Recommended" badges.
   - `updates.rs` derives its endpoint solely from `CARGO_PKG_REPOSITORY`, enforces fail-closed **Minisign (Ed25519)** signature verification over `SHA256SUMS.txt.minisig` (`tag:`/`repo:` trusted-comment match, `allow_legacy = false`) plus streaming SHA-256 verification, blocks outbound checks when `local_only == true`, and enables automatic updates (`UPDATES_ENABLED = true`; Windows Authenticode remains log-only with `REQUIRE_AUTHENTICODE = false` pending SignPath Foundation approval).

---

## A. Studio v3 Craft Visual System (`theme.rs` & `assets/brand/`)

Skarn's aesthetic is **Precision Hardware Machined Instrument**: matte mineral surfaces, laser-etched `1px` architectural hairlines (`grid_major`, `grid_minor`, `grid_intersect`), recessed milled wells (`well`), and calm flat layering spanning three calibrated themes in `apps/skarn-gpui/src/theme.rs`.

### A.1 Brand Mark & Pyrite Accent Reference
- **Split Hexagonal Mineral Monolith:** Master vector artwork resides in `assets/brand/`:
  - `skarn-mark.svg` (64×64 color mark with `#12110F` cleavage core, honed basalt/alabaster halves, and tapered `#C9A24B` warm pyrite S-vein at 30° cleavage angles)
  - `skarn-mark-16.svg` (16×16 optical mark)
  - `skarn-wordmark-dark.svg` / `skarn-wordmark-light.svg`
- **In-App Monochrome Emblem & Icon Set:** `StudioIcon::Emblem` plus 57 chrome glyphs (**58 monochrome SVGs total**) live in `apps/skarn-gpui/src/ui/icons.rs`.
- **Theme-Calibrated Runtime Pyrite Tokens:** While the master brand SVG uses `#C9A24B`, runtime UI surfaces read `StudioTheme::pyrite`, tuned per theme for WCAG AA+ contrast: `#d99b52` (`BasaltDark`), `#8f5b14` (`AlabasterDaylight`), and `#d4a359` (`CordieriteGalaxy`).

### A.2 Five-Step Surface Ladder & Verified Contrast (`StudioTheme`)

Contrast ratios below are computed directly from the exact hex literals in `apps/skarn-gpui/src/theme.rs` using WCAG 2.1 relative luminance (`StudioTheme::contrast_ratio`).

#### 1. Basalt Dark (`ThemeVariant::BasaltDark` — `settings_key: "skarn-dark"`, default)
*Warm volcanic hornfels.*

| Role | `StudioTheme` Field | Hex | Physical Layer |
|---|---|---|---|
| **Step 0: Recessed Well** | `well` | `#0d0c0b` | Composer input well, search wells, terminal viewport, recessed pills |
| **Step 1: Canvas / Ground** | `ground` | `#131210` | Transcript ground, active `CodeEditorView`, `DiffView` reading plane |
| **Step 1b: Faint Surface** | `faint` | `#161512` | Subtle alternating / recessed chrome bands |
| **Step 2: Chassis Surface** | `surface` | `#191815` | `titlebar.rs`, `sidebar.rs`, `inspector_pane.rs`, bottom dock |
| **Step 3: Elevated Card** | `elevated` | `#211f1c` | Message/tool/approval/question cards, settings cards, workflow plates |
| **Step 4: Raised Control** | `surface_3` | `#2a2723` | Resting interactive buttons, chips, segmented thumbs (`surface_hover`: `#2e2b26`, `surface_active`: `#36322d`) |
| **Step 5: Floating Deck** | `surface_floating` | `#24221f` | `StudioModal`, `StudioPopover`, `StudioContextMenu`, `CommandPalette`, toasts |
| **Gridlines** | `grid_major` / `grid_minor` / `grid_intersect` | `#36322d` / `#262320` / `#4a453e` | Pane seams / internal dividers / T-junction intersections |
| **Text Ladder** | `ink_bright` / `ink_primary` / `ink_secondary` / `ink_muted` / `ink_disabled` | `#f0ede6` / `#ddd8ce` / `#a49e93` / `#8f897e` / `#666057` | Headers & focused ink / body / secondary / metadata / disabled |
| **Accent & Semantics** | `pyrite` (`pyrite_ink`) / `ok` / `warn` / `err` / `info` | `#d99b52` (`#0d0c0b`) / `#4ebf8b` / `#e0a64b` / `#e06c65` / `#6fa6d9` | Brand mineral accent & semantic truth (+ matching `*_well` and `tint_*` tokens) |

**Verified Basalt Dark WCAG Contrast (`lum(ground) = 0.00608`, `lum(ink_bright) = 0.8481`):**
- `ink_primary` on `ground`: **`13.18:1`** | `surface`: **`12.50:1`** | `elevated`: **`11.58:1`** | `surface_3`: **`10.47:1`**
- `ink_bright` on `surface`: **`15.19:1`** | `elevated`: **`14.06:1`**
- `ink_secondary` on `ground`: **`7.03:1`** | `surface`: **`6.67:1`** | `elevated`: **`6.18:1`**
- `ink_muted` on `ground`: **`5.39:1`** | `surface`: **`5.11:1`** | `elevated`: **`4.73:1`**
- `pyrite_ink` on `pyrite`: **`8.15:1`** | `pyrite` on `ground`: **`7.81:1`** | `surface`: **`7.41:1`**
- `grid_major` over `surface`: **`1.40:1`**
- Status inks on `surface`: `ok` **`7.73:1`**, `warn` **`8.22:1`**, `err` **`5.50:1`**, `info` **`6.88:1`**

---

#### 2. Alabaster Daylight (`ThemeVariant::AlabasterDaylight` — `settings_key: "light"`)
*Honed architectural limestone.*

| Role | `StudioTheme` Field | Hex | Physical Layer |
|---|---|---|---|
| **Step 0: Recessed Well** | `well` | `#e5e0d5` | Inputs, segmented troughs, recessed tracks |
| **Step 1: Canvas / Ground** | `ground` | `#faf8f4` | Reading plane, active code editor & transcript |
| **Step 1b: Faint Surface** | `faint` | `#eae6dc` | Subtle chrome band |
| **Step 2: Chassis Surface** | `surface` | `#efece4` | Titlebar, sidebar, inspector, bottom dock |
| **Step 3: Elevated Card** | `elevated` | `#f6f4ee` | Tool/approval/question/settings cards |
| **Step 4: Raised Control** | `surface_3` | `#fdfcf9` | Raised buttons/chips (`surface_hover`: `#e8e3d8`, `surface_active`: `#dfdad0`) |
| **Step 5: Floating Deck** | `surface_floating` | `#fdfcf9` | Modals, popovers, context menus, command palette |
| **Gridlines** | `grid_major` / `grid_minor` / `grid_intersect` | `#c9c2b5` / `#dfdad0` / `#9e9687` | Primary seams / internal rules / T-junctions |
| **Text Ladder** | `ink_bright` / `ink_primary` / `ink_secondary` / `ink_muted` / `ink_disabled` | `#161411` / `#26231e` / `#575147` / `#686156` / `#8e877b` | Headers / body / secondary / metadata / disabled |
| **Accent & Semantics** | `pyrite` (`pyrite_ink`) / `ok` / `warn` / `err` / `info` | `#8f5b14` (`#fdfcf9`) / `#1b6e47` / `#8a5600` / `#a82a24` / `#255e8f` | Accent & semantic truth (+ matching `*_well` and `tint_*` tokens) |

**Verified Alabaster Daylight WCAG Contrast (`lum(ground) = 0.93990`, `lum(ink_bright) = 0.0071`):**
- `ink_primary` on `ground`: **`14.76:1`** | `surface`: **`13.26:1`** | `elevated`: **`14.23:1`** | `surface_3`: **`15.26:1`**
- `ink_bright` on `surface`: **`15.57:1`** | `elevated`: **`16.72:1`**
- `ink_secondary` on `ground`: **`7.41:1`** | `surface`: **`6.65:1`** | `elevated`: **`7.14:1`**
- `ink_muted` on `ground`: **`5.77:1`** | `surface`: **`5.18:1`** | `elevated`: **`5.56:1`**
- `pyrite_ink` on `pyrite`: **`5.57:1`** | `pyrite` on `ground`: **`5.39:1`** | `surface`: **`4.84:1`**
- `MonolithIndicator` pyrite seam vs dark cleavage core (`#161411`): **`5.87:1`** at rest / **`7.96:1`** at shear peak
- `grid_major` over `surface`: **`1.50:1`**
- Status inks on `surface`: `ok` **`5.28:1`**, `warn` **`5.21:1`**, `err` **`5.89:1`**, `info` **`5.78:1`**

---

#### 3. Cordierite Galaxy (`ThemeVariant::CordieriteGalaxy` — `settings_key: "galaxy"`)
*Deep cordierite indigo. Strict invariant enforced in `theme.rs` tests: `relative_luminance(ground) < 0.02` and `relative_luminance(ink_bright) < 0.95`. Zero pure `#ffffff` fills.*

| Role | `StudioTheme` Field | Hex | Physical Layer |
|---|---|---|---|
| **Step 0: Recessed Well** | `well` | `#08080e` | Inputs, segmented troughs, recessed tracks |
| **Step 1: Canvas / Ground** | `ground` | `#0d0d16` | Reading plane, active code editor & transcript |
| **Step 1b: Faint Surface** | `faint` | `#10101b` | Subtle chrome band |
| **Step 2: Chassis Surface** | `surface` | `#131320` | Titlebar, sidebar, inspector, bottom dock |
| **Step 3: Elevated Card** | `elevated` | `#1a1a2b` | Tool/approval/question/settings cards |
| **Step 4: Raised Control** | `surface_3` | `#222238` | Raised buttons/chips (`surface_hover`: `#26263f`, `surface_active`: `#2a2a44`) |
| **Step 5: Floating Deck** | `surface_floating` | `#1e1e32` | Modals, popovers, context menus, command palette |
| **Gridlines** | `grid_major` / `grid_minor` / `grid_intersect` | `#302f4c` / `#212136` / `#434269` | Primary seams / internal rules / T-junctions |
| **Text Ladder** | `ink_bright` / `ink_primary` / `ink_secondary` / `ink_muted` / `ink_disabled` | `#e4e2f2` / `#cecce2` / `#9694b2` / `#8381a2` / `#5d5b78` | Headers / body / secondary / metadata / disabled |
| **Accent & Semantics** | `pyrite` (`pyrite_ink`) / `ok` / `warn` / `err` / `info` | `#d4a359` (`#08080e`) / `#56c28f` / `#dfaa53` / `#e2737d` / `#7baee3` | Accent & semantic truth (+ matching `*_well` and `tint_*` tokens) |

**Verified Cordierite Galaxy WCAG Contrast (`lum(ground) = 0.00431 < 0.02`, `lum(ink_bright) = 0.7730 < 0.95`):**
- `ink_primary` on `ground`: **`12.30:1`** | `surface`: **`11.70:1`** | `elevated`: **`10.89:1`** | `surface_3`: **`9.87:1`**
- `ink_bright` on `surface`: **`14.42:1`** | `elevated`: **`13.42:1`**
- `ink_secondary` on `ground`: **`6.61:1`** | `surface`: **`6.29:1`** | `elevated`: **`5.85:1`**
- `ink_muted` on `ground`: **`5.18:1`** | `surface`: **`4.93:1`** | `elevated`: **`4.59:1`**
- `pyrite_ink` on `pyrite`: **`8.73:1`** | `pyrite` on `ground`: **`8.45:1`** | `surface`: **`8.04:1`**
- `grid_major` over `surface`: **`1.43:1`**
- Status inks on `surface`: `ok` **`8.33:1`**, `warn` **`8.77:1`**, `err` **`6.12:1`**, `info` **`7.89:1`**

---

### A.3 Concentric Geometry, Hairlines & Spatial Rhythm

Defined as typed `f32` constants in `apps/skarn-gpui/src/theme.rs` and `apps/skarn-gpui/src/runtime_bridge.rs`:
- **Radius Scale:** `RADIUS_0 = 0.0`, `RADIUS_1 = 2.0`, `RADIUS_2 = 4.0`, `RADIUS_SM = 6.0`, `RADIUS_MD = 10.0`, `RADIUS_LG = 14.0`, `RADIUS_PILL = 999.0`.
- **Chrome Geometry (`theme.rs`):**
  - `TITLEBAR_HEIGHT_PX = 40.0` (custom frameless Windows 3-zone titlebar; `image_preview_window.rs` uses a compact `36px` bar)
  - `SIDEBAR_WIDTH_PX = 260.0` (Standalone `AgentsWindow` collapsible left rail)
  - `SIDEBAR_ACCENT_PX = 2.0` (active row / toast stripe width)
  - `EDITOR_SIDEBAR_WIDTH_PX = 240.0` (`EditorWindow` left `Files | Changes` rail)
  - `EDITOR_AGENT_DOCK_WIDTH_PX = 380.0` (`EditorWindow` right agent dock)
- **Right Inspector & Bottom Dock Geometry (`runtime_bridge.rs`):**
  - `INSPECTOR_DEFAULT_WIDTH_PX = 380.0`
  - `INSPECTOR_MIN_WIDTH_PX = 300.0`
  - `INSPECTOR_MAX_WIDTH_PX = 560.0` (`INSPECTOR_MAX_WIDTH_FLOOR_PX = 480.0`)
  - `COMPOSER_MIN_WIDTH_PX = 360.0` (enforced floor for transcript/composer during resize & expand)
  - `INSPECTOR_EXPANDED_RATIO = 0.68` (`INSPECTOR_EXPANDED_MIN_PX = 680.0`)
  - `INSPECTOR_AUTO_SURFACE_MIN_VIEWPORT_PX = 1280.0`
  - `BOTTOM_DOCK_DEFAULT_HEIGHT_PX = 240.0` (clamped `140.0..540.0`)
- **Single-Sided Architectural Hairlines:** Assign `border_b_1()`, `border_r_1()`, `border_l_1()`, `border_t_1()` strictly to the owning cell using `t.grid_major` for shell seams and `t.grid_minor` for internal dividers, avoiding doubled `2px` seams at 100% / 125% / 150% Windows DPI.
- **No Drop-Shadow Noise on Scroll Rows:** Virtualized rows (`gpui::list` in `transcript.rs`, `gpui::uniform_list` in `explorer_pane.rs`, `diff_view.rs`, `code_editor.rs`, `file_preview_pane.rs`, and `terminal_pane.rs` cells) use flat `StudioTheme` fills + `1px` `grid_minor` hairlines only.

---

### A.4 Typography, Tabular Numerals & Semantic Restraint

- **Embedded SIL OFL Typefaces (`theme::embedded_font_bytes()`):**
  - **UI & Headings (`FONT_UI`):** `"Schibsted Grotesk"` (`Regular`, `Italic`, `Medium`, `MediumItalic`, `SemiBold`, `SemiBoldItalic`).
  - **Code, Keys, Paths & Numeric Readouts (`FONT_MONO`):** `"CommitMono"` (`400-Regular`, `400-Italic`, `450-Regular`, `450-Italic`, `700-Regular`, `700-Italic`).
- **Tabular Numerals (`theme::tabular_nums()`):** OpenType `("tnum", 1)` font feature applied on:
  - Code editor line gutters (`code_editor.rs`) and unified diff old/new line numbers (`diff_view.rs`)
  - File preview `+N -M` badges (`file_preview_pane.rs`), recap strips, and live composer diff pill (`composer.rs`)
  - Context-window percentages, turn durations, and Active Task Peek `● N/M` counter (`composer.rs`)
  - Decision trace latencies, risk counts, and workflow statuses (`decisions_pane.rs`, `workflows_pane.rs`)
  - Screenshot dimensions in `image_preview_window.rs`
  - Terminal monospace grid (`terminal_pane.rs`)
- **Syntax & ANSI Palettes:** Both live inside `StudioTheme` (`syn_*`, `editor_*`, `diff_*`, and `ansi_palette() -> [Rgba; 16]`) so `markdown.rs`, `code_editor.rs`, `diff_view.rs`, and `terminal_pane.rs` switch instantaneously across all 3 mineral themes with zero neon defaults.
- **Semantic Accent Restraint:** Chrome, rails, and resting controls stay calm mineral neutrals. Color saturation is reserved strictly for actionable truth: `pyrite` (focus/primary intent), `ok` (added/ready/passed), `warn` (modified/medium risk/caution), `err` (deleted/blocked/high-critical risk/failed), and `info` (running/informational).

---

### A.5 Zero-Latency Keyboard Feedback & Material Firewall

- **Instant Direct Manipulation:** Switching tabs (`Sessions` / `Automations`, `Agents` / `Tasks` / `Changes` / `Files`, `Terminal` / `Decisions` / `Workflows`), Command Palette (`Ctrl+K`), Quick Open (`Ctrl+P`), context-menu traversal (`Up`/`Down`/`Enter`/`Esc`), and modal dismissal (`Esc`) execute with zero sluggish transitions.
- **Pure-GPUI Reduced-Motion-Safe Animation:** Only purposeful state indicators animate — primarily `MonolithIndicator`'s Cleavage Shear cycle (`AnimationExt::with_animation`, ~`1.8s` loop, zero Rust timers, static closed hex under `App::reduce_motion` and non-`Working` states) and active `Tasks` tab indicator pulses.
- **Anti-Slop Material Firewall:** Zero neon glows, zero glass blur, zero fake progress bars, zero decorative spinner clutter. Overlay dimming uses the single sanctioned `t.scrim` token inside `StudioModal`.

---

## B. Craft Constitution v2 (GPUI Native Enforcement)

Active desktop craft is governed strictly by pure-Rust GPUI compile-time, unit, headless-UI, and repository gates:

1. **Single Color & Font Source (`theme.rs`):** All palette colors, semantic tints, syntax hues, diff tints, ANSI colors, font family names, radii, and core chrome widths live in `apps/skarn-gpui/src/theme.rs`. Feature modules consume `StudioTheme` tokens rather than ad-hoc `rgb(0x...)` / `rgba(0x...)` literals.
2. **Reuse Shared Primitives (`ui/`):** Controls, dialogs, popovers, toggle rows, callouts, inputs, empty states, context menus, monolith indicators, and monochrome icons compose `ui/primitives.rs`, `ui/icons.rs`, and `ui/context_menu.rs`.
3. **Zero Unwired Chrome (Live or Absent):** Every button, badge, pill, menu entry, and HUD readout binds directly to real `RuntimeBridge` state or action handlers.
4. **3-Theme Parity & Contrast Proof:** `theme::tests::*` and `ui::primitives::tests::monolith_palette_maintains_contrast_across_all_mineral_themes` enforce WCAG contrast and Galaxy luminance guardrails across `BasaltDark`, `AlabasterDaylight`, and `CordieriteGalaxy`.
5. **Narrow & Wide Layout Safety:** Interactive footers, headers, cards, modals, Markdown tables, and popovers pass headless `#[gpui::test]` bounds assertions across compact (`360px` pane / `640×460`), standard (`900×620`), and wide (`1280×800` / `1280×760`) viewports with zero overflow, clipping, or sibling overlap.
6. **System-Wide Scroll Isolation:** All floating overlays (`StudioModal`, `StudioPopover`, `StudioContextMenu`, composer HUD/task/picker popovers) and docked side panes apply `.occlude()` + `.on_scroll(|_, _, cx| cx.stop_propagation())` so wheel gestures never bleed into the transcript.
7. **Supply-Chain & Brand Gate:** Zero unauthorized upstream endpoints, zero idle browser instantiation, and zero legacy brand hits under `node .agents/skills/skarn-supply-chain-gate/scripts/check-legacy-refs.mjs --strict`.

---

## C. Implemented Surfaces & Primitives (`apps/skarn-gpui/src/`)

### C.1 Foundation & Shared Primitives (`ui/` + `theme.rs`)

| Module | Implemented Surface & Contracts |
|---|---|
| **`theme.rs`** | `BasaltDark`, `AlabasterDaylight`, `CordieriteGalaxy`; embedded `Schibsted Grotesk` + `CommitMono` (12 `.ttf` files); `tabular_nums()`; radii/chrome constants; WCAG contrast & luminance unit tests. |
| **`ui/primitives.rs`** | `StudioButton` (`icon_only` + `ButtonVariant`), `StudioCallout` (`CalloutTone`), `StudioToggleRow` (accessible settings toggle card row), `StudioEmptyState`, `StudioModal` (`studio-modal-surface`, `t.scrim` backdrop, `.occlude()` + scroll stop), `StudioPopover` (anchored, viewport-clamped, `.occlude()` + scroll stop), `StudioTextInput` (masked, monospace, compact, horizontal caret scrolling), and pure-GPUI vector `MonolithIndicator` (`PathBuilder` + `AnimationExt::with_animation` Cleavage Shear: `0.8px` @ `16px`, `1.5px` @ `24–28px`, `App::reduce_motion` safe, Alabaster `1px` right hairline & `>= 5.8:1` pyrite seam base contrast). |
| **`ui/icons.rs`** | **58 embedded monochrome SVGs** (`StudioIcon::Emblem` + 57 chrome icons, `16×16` optical grid, `1.5px` stroke, round caps/joins) served zero-IO via `StudioAssetSource`. |
| **`ui/context_menu.rs`** | `StudioContextMenu` rendered via `deferred(anchored())`, viewport clamping, `Up`/`Down`/`Enter`/`Esc` keyboard navigation, separators, headers, danger/disabled tones, `CommitMono` shortcut hints, scroll isolation. |

---

### C.2 Window Shells, Navigation & Overlays

| Module | Implemented Surface |
|---|---|
| **`titlebar.rs`** | Frameless `40px` 3-zone Windows titlebar: Left (`StudioIcon::Emblem` + sidebar toggle `Ctrl+B`), Center (borderless single-line active session title + drag region), Right (`TranscriptViewMode` switcher `Ctrl+O`, Settings gear `Ctrl+,`, Min/Max/Close caption controls). First prompt submission replaces placeholder titles live. |
| **`sidebar.rs`** | Collapsible `260px` `AgentsWindow` left rail with `Sessions` \| `Automations` segmented switcher, `+ New Session` (`Ctrl+N`), live search filter, workspace switcher (including manual `New Session in Worktree`), project-grouped single-line session rows with mutual-exclusivity status priority, hover/focus `Pin` / inline `Rename` / `Delete`, and `StudioContextMenu`. |
| **`command_palette.rs`** | Unified `Ctrl+K` Command Palette shared across `AgentsWindow` & `EditorWindow` via `StudioModal` + `StudioTextInput`; fuzzy search spans sessions, recent workspaces, files, themes, view modes, panels, workflows, and Live Browser toggle. |
| **`settings_modal.rs`** | Dedicated `Ctrl+,` / `Esc` modal workstation (`SettingsTab::{Providers, Workspace, Appearance, Updates}`) using `StudioModal` and `StudioToggleRow` (including Coding Planes cards/install/uninstall/OAuth, `Startup mode` `Agent only`/`Editor only`/`Both`, `Check CLI Updates`, `appearance.auto_open_tasks_card`, `local_only`, sound cues, rich composer, and startup update toggle). Backed by `skarn-settings` + OS keyring (`skarn-ide`). BYOK-only, reactive mineral theme switching, and explicit `local_only` blocking copy. |
| **`image_preview_window.rs`** | Independent frameless pop-out preview window (`36px` titlebar, `width × height` in `CommitMono` `tnum`, `Fit` / `100%`, `Copy Image`, `Pin on Top`, wheel zoom, drag pan, `Esc` close). Tracked independently in `WindowRegistry::preview_windows`. |

---

### C.3 Virtualized Transcript & Markdown Engine (`transcript.rs`, `markdown.rs`)

- **Per-Block Virtualized `ListState`:** Uses `ListState::new(0, ListAlignment::Bottom, px(400.0))` with `FollowMode::Tail` anchoring so completed prefix blocks stay immutable while streaming.
- **50 ms Coalesced Streaming:** `runtime_bridge::STREAM_COALESCE_MS = 50` (~20 Hz bursts) with pending delta preservation and observer guards; timer ticks and inspector drag-resizes avoid unnecessary list splices/notifies.
- **Block Memoization (`MarkdownBlockCache`):** `pulldown-cmark` 0.13 GFM parser + multi-language syntax tokenizer with streaming unclosed-fence resilience, memoized per block in `markdown.rs`, and 1-click Copy.
- **Native Multi-Block I-Beam Selection:** `SelectableBlockRegistry` supports drag selection and clipboard copy across multiple blocks even while live streaming appends tail deltas.
- **Inline Clickable Workspace File Chips:** Wrapped file chips resolve paths via `ResolveFileChipCallback` and open previews via `OpenFileChipCallback`; click opens preview while drag selects text without accidentally firing navigation.
- **3-State Live Thinking Header (`LiveThinkingMode`):** Cycles `CompactTail -> ExpandedSteps -> Collapsed`. Keeps `live-thinking-tail-well` (8-line / 480-char non-scrolling well) stably mounted across tool-step boundaries without flashing pre-tool narration as temporary body prose; partial-turn tool history preserves completed `(assistant tool_calls, tool_results)` pairs with orphan sanitization across iteration caps, stops, and mid-turn errors.
- **Horizontally Scrollable GFM Tables:** Content-aware minimum column widths in `markdown.rs` enforce `TABLE_MIN_COL_PX = 96.0`, `TABLE_PROSE_MIN_COL_PX = 140.0`, and `TABLE_MAX_MIN_COL_PX = 220.0`, scrolling horizontally in narrow panes (`360px`) instead of crushing headers or words mid-character.
- **Approvals, Work Summary & Search:** Single collapsed `TurnWorkSummary` across multi-round turns, visible inline approval cards outside drawers, `Ctrl+F` transcript search, and `Jump to latest` detachment honoring `FollowMode::Normal`.

---

### C.4 Smart Rich Composer & Interactive Prompts (`composer.rs`, `question_card.rs`)

- **Live Typora-Style Markdown Highlighting:** Multi-line native `EntityInputHandler` with inline Markdown styling, `Enter` send, `Shift+Enter` newline, `Esc`/Stop cancel, `/` slash commands, `@` file mentions, and image drag/drop + `BMP -> PNG` clipboard paste with vision-capability gating.
- **Smart Auto-Fencing & Revert:** Automatically fences pasted multi-line code blocks and supports 1-keystroke `Ctrl+Z` revert back to raw plain text.
- **Large-Paste Snippet Chips (`PendingTextSnippet`):** Converts large pasted payloads into removable/expandable `PendingTextSnippet` chips so drafts remain readable and bounded inside the composer envelope.
- **V1 Composer Workspace HUD (`composer-grounding-strip`):**
  - Workspace & branch pill (`<Workspace> · <branch> ▾`) opening viewport-clamped `composer-workspace-popover` (with quick actions, `New Session in Worktree`, and `composer-ws-changes-row` routing to Inspector `Changes`).
  - Live working-tree `+A -D` diff pill (hidden when scratch or clean).
  - Active Task Peek pill (`composer-task-peek-pill`, compact `● N/M` status readout) opening `composer-tasks-popover` (`composer-tasks-popover-scroll` + `composer-tasks-open-inspector`), automatically collapsing when Inspector `Tasks` opens.
- **Trust & Mode Controls:** Zero-emoji decision modes (`Review`, `Auto`, `Autopilot`) plus internal `Read-only (Plan)` via `Shift+Tab` with `PlanCard` approval flow, branded two-panel plane & model switcher (`Plane & Provider` + `Models` with `>10` quick search and inline `Thinking Effort`), and compact `tabular-nums` context-window indicator + popover.
- **Dedicated `QuestionCard` (`question_card.rs`):** Replaces Approve/Deny chrome for `ask_user_question` with `StudioIcon::Question` header, `Question 1 of N` badge, `1.`–`9.` single/multi-select option rows, inline custom answer `StudioTextInput`, `Submit Answer` / `Skip`, and quiet read-only Q&A receipt.

---

### C.5 Docked Right Inspector, Preview, Diff & Lazy Live Browser

| Module | Implemented Surface |
|---|---|
| **`inspector_pane.rs`** | Docked right inspector (`agents-right-inspector`) with `Agents` \| `Tasks` \| `Changes` \| `Files` tabs and dynamic counts. Auto-opening animated `Tasks` tab respects `appearance.auto_open_tasks_card` and manual dismiss per turn. **6px drag-to-resize rail** (`inspector-resize-handle`) clamps width to `[300px, max_for_viewport]` while preserving the **`360px` composer floor** (`COMPOSER_MIN_WIDTH_PX`); **double-click resets** to **`380px`** (`INSPECTOR_DEFAULT_WIDTH_PX`). **Transient Expand/Restore toggle** (`inspector-expand-btn`) widens to `min(available, max(680px, viewport * 0.68))` without overwriting the user's saved normal width. Zero transcript rebuilds (`splice_count`/`notify_count`) during drag-resize. |
| **`file_preview_pane.rs`** | Readable `Preview \| Diff` pane: Back, leaf filename + dimmed path, `+N -M` (`CommitMono` `tnum`), segmented `Preview \| Diff` toggle, `Copy Path`, `Copy Content`, 1-click `Open in Editor`, Markdown GFM rendering, virtualized syntax-highlighted source preview, live disk refresh, and path-traversal guard. |
| **`diff_view.rs`** | Virtualized `gpui::uniform_list` unified diff viewer backed by `skarn_git::FileDiff`, `CommitMono` `tnum` old/new gutters, and matte mineral add/remove/hunk tints (`diff_add_bg`, `diff_rem_bg`, `diff_hunk_bg`). |
| **`live_browser.rs`** | Lazy on-demand Windows `wry::WebView` preview with loopback URL guardrail, desktop/tablet/mobile viewport presets, and console-context forwarding to `composer.rs`. Zero helper processes on boot; immediate teardown on close. |

---

### C.6 Editor Workbench & Process Bottom Dock

| Module | Implemented Surface |
|---|---|
| **`explorer_pane.rs`** | Virtualized file tree backed by `FileTreeDto`, `skarn_git::FileStatus` badges (`M`/`A`/`U`/`D`/`R`), `Ctrl+P` Quick Open (`skarn_fs::fuzzy::fuzzy_find`), manual `New Session in Worktree` button, and `StudioContextMenu`. |
| **`git_pane.rs`** | Native `skarn-git` pane grouping `Staged`, `Worktree`, and `Untracked` entries with `Stage`, `Unstage`, `Discard`, and `Commit` wired to `RuntimeBridge`. |
| **`code_editor.rs`** | Native multi-tab editor backed by `skarn_core::Buffer` (`ropey`): virtualized `CommitMono` viewport, right-aligned `tnum` line gutter, active-line tint, theme-tuned syntax highlighting, `EntityInputHandler`, click/drag selection, undo/redo, auto-indent, `Ctrl+S` save, inline LSP diagnostic markers, and bottom status strip. |
| **`terminal_pane.rs`** | Native GPU terminal (`vt100` 0.18 + `skarn_runtime::terminal`) using `CommitMono` and `t.ansi_palette()`; multi-tab ConPTYs with Windows `CREATE_NO_WINDOW` hygiene, auto-resized `cols × rows`, wheel scrollback, `Ctrl+C` vs `Ctrl+Shift+C`/`V`, and OSC title handling. |
| **`workflows_pane.rs`** | Shared between `AgentsWindow` left rail (`Automations`) and bottom dock (`Workflows`); displays discovered workspace workflows, run status, approvals, and stop/run actions. |
| **`decisions_pane.rs`** | Guardrails audit trail in bottom dock (`Decisions` tab): live `local_only` toggle, active `ScopedGrantDto` list with 1-click revoke, and `DecisionTraceDto` history (FSM phase, risk level, tier, privacy blocks, latency, reason codes). |

---

## D. Planned / Roadmap (Post-`v0.2.0` on `4bbbc05`)

*Note: `ExecutionPlane` / `PlaneRegistry` / `NativeSkarnPlane`, `ExternalCliPlane` (`Claude Agent`), `CodexAppServerPlane` (`Codex`), `AcpPlane` (`Antigravity`, `Gemini CLI`, & custom ACP), opt-in per-session Git worktrees (`crates/skarn-git/src/worktree.rs`), 5h/7d Usage HUD, `AgentLaunchEmblem`, 1-click CLI plane updater, branded two-panel plane/model switcher, and the Minisign Ed25519 verified in-app updater (`UPDATES_ENABLED = true`) shipped in `v0.2.0`.*

| Target | Planned Capability | Current State on `v0.2.0` (`4bbbc05`) |
|---|---|---|
| **Windows Authenticode Code Signing** | Sign Windows release binaries/installers via SignPath Foundation and flip `REQUIRE_AUTHENTICODE = true` in `apps/skarn-gpui/src/updates.rs`. | Pending SignPath Foundation approval; `UPDATES_ENABLED = true` already enforces fail-closed Minisign (Ed25519) verification across Windows and Linux. |
| **Verification & Terminal Polish (`v0.2.1`)** | Raw PTY toggle, turn checkpoints UI, and LSP closed-loop verification. | Planned post-`v0.2.0`. |
| **Automated GPUI Screenshot Capture & RAM Regression Bar** | Scripted multi-theme screenshot capture harness and locked numeric cold-boot MB ceiling in CI/eval runs. | Manual verification + headless `#[gpui::test]` bounds/scroll/layout suite active (see [SKARN_FRONTEND_EVAL_SPEC.md](SKARN_FRONTEND_EVAL_SPEC.md)). |
