# Skarn Frontend Evaluation Spec — Pure-Rust GPUI Loss Function, Selectors & Gates

> **Status:** Living Evaluation Specification aligned to `v0.2.0` (`4bbbc05`) — Pure-Rust GPUI (`apps/skarn-gpui` + 10 core crates under `crates/`)
> **Purpose:** Make frontend design, craft, and layout-engineering quality — including any "beat Kimi K3.1 Pro" claim — a measurable, falsifiable test executed directly against Skarn's native GPUI desktop shell.
> **Governing Contracts:** [SKARN_REDESIGN_SPEC.md](SKARN_REDESIGN_SPEC.md), [.agents/skills/skarn-craft-constitution/SKILL.md](../.agents/skills/skarn-craft-constitution/SKILL.md), [.agents/skills/skarn-decision-invariants/SKILL.md](../.agents/skills/skarn-decision-invariants/SKILL.md), [.agents/skills/skarn-supply-chain-gate/SKILL.md](../.agents/skills/skarn-supply-chain-gate/SKILL.md)

---

## 0. Grounding Findings (`v0.2.0` / `4bbbc05`)

Measured directly against the workspace — `apps/skarn-gpui` is the sole desktop shell, tested natively with GPUI's headless test harness (zero browser automation frameworks required):

| Asset | Path | State |
|---|---|---|
| **Sole Desktop UI** | `apps/skarn-gpui/` | Pure-Rust GPUI (`gpui = "0.3.0"`, `gpui_platform = "0.3.0"`), ~80 MB idle RAM, 11.09 MiB Inno Setup Windows installer (`v0.1.3` measured baseline) + Linux `x86_64` `.tar.gz`/`.deb`. |
| **10 Core Library Crates** | `crates/` | `skarn-core`, `skarn-fs`, `skarn-lsp`, `skarn-git`, `skarn-ai`, `skarn-settings`, `skarn-protocol`, `skarn-workflow`, `skarn-decision`, `skarn-runtime` (11 total workspace members with `apps/skarn-gpui`). |
| **Token & Theme Source** | `apps/skarn-gpui/src/theme.rs` | Authoritative typed palettes (`BasaltDark`, `AlabasterDaylight`, `CordieriteGalaxy`), embedded fonts, radii/chrome constants, `tabular_nums()`, and WCAG 2.1 contrast tests. |
| **Brand Master SVGs** | `assets/brand/` | `skarn-mark.svg` (`#C9A24B` pyrite S-vein), `skarn-mark-16.svg`, `skarn-wordmark-dark.svg`, `skarn-wordmark-light.svg`. |
| **Embedded Fonts** | `apps/skarn-gpui/assets/fonts/` | 12 bundled SIL OFL `.ttf` files: `Schibsted Grotesk` (UI) and `CommitMono` (mono/`tnum`). |
| **Reusable UI Layer** | `apps/skarn-gpui/src/ui/` | `primitives.rs` (`StudioModal`, `StudioPopover`, `StudioToggleRow`, `StudioCallout`, `MonolithIndicator`, `StudioButton`, `StudioTextInput`, `StudioEmptyState`), `icons.rs` (**58 monochrome SVGs**), `brand_icon.rs` (**24 bundled 64×64 PNGs**), `launch_emblem.rs` (`AgentLaunchEmblem`), `motion.rs`, `context_menu.rs`. |
| **Headless Test Suite** | `apps/skarn-gpui/src/**/*.rs` | Headless `#[gpui::test]`, unit, and async suites run via `cargo test -p skarn-gpui --bin skarn-gpui --locked --target-dir target` (`v0.1.1` baseline: 118 tests prior to `v0.2.0` additions). |
| **Lazy Browser Dep** | `wry = "0.58"` (Windows-only) | Linked exclusively by `live_browser.rs`. Zero browser helper processes spawned on cold boot; attached only on explicit toggle and dropped on close. |
| **Supply-Chain & Brand Gate** | `.agents/skills/skarn-supply-chain-gate/scripts/check-legacy-refs.mjs` | Verifies zero P0 supply-chain hits and (with `--strict`) zero legacy brand leaks. |
| **Design Archive** | `design/Skarn-Studio-v3.figcraft` | Binary archive. `theme.rs`, `assets/brand/`, and [SKARN_REDESIGN_SPEC.md](SKARN_REDESIGN_SPEC.md) are the authoritative compiled contract. |

---

## 1. The Design Contract (Grounded in `theme.rs` & `assets/brand/`)

All evaluation gates derive directly from the compiled GPUI architecture:

- **3 Calibrated Mineral Themes:** `BasaltDark` (`skarn-dark`), `AlabasterDaylight` (`light`), and `CordieriteGalaxy` (`galaxy`), sharing the 5-step surface ladder: `well` -> `ground` -> `surface` -> `elevated` -> `surface_3` / `surface_floating`.
- **Galactic Luminance Guardrail:** `CordieriteGalaxy` enforces `relative_luminance(ground) < 0.02` and `relative_luminance(ink_bright) < 0.95` (zero pure `#ffffff`).
- **Pyrite Brand & Theme Accents:** Split Hexagonal Mineral Monolith master SVG uses `#C9A24B` (`assets/brand/skarn-mark.svg`); runtime UI accents are theme-tuned via `StudioTheme::pyrite` (`#d99b52` Basalt Dark, `#8f5b14` Alabaster Daylight, `#d4a359` Cordierite Galaxy).
- **Architectural `1px` Hairlines:** Single-sided seams using `grid_major`, `grid_minor`, and `grid_intersect`. Zero neon glows, zero glass blur, zero drop-shadow clutter on virtualized scroll rows.
- **Typography & Tabular Numerals:** Embedded `Schibsted Grotesk` (UI) + `CommitMono` (code, gutters, paths, badges, metrics) with `theme::tabular_nums()` (`("tnum", 1)`) on every numeric readout.
- **Concentric Radii & Chrome Constants:** `RADIUS_0 = 0.0`, `RADIUS_1 = 2.0`, `RADIUS_2 = 4.0`, `RADIUS_SM = 6.0`, `RADIUS_MD = 10.0`, `RADIUS_LG = 14.0`, `RADIUS_PILL = 999.0`; `TITLEBAR_HEIGHT_PX = 40.0`, `SIDEBAR_WIDTH_PX = 260.0`, `EDITOR_SIDEBAR_WIDTH_PX = 240.0`, `EDITOR_AGENT_DOCK_WIDTH_PX = 380.0`, `SIDEBAR_ACCENT_PX = 2.0`; Inspector `300px` min / `380px` default / `360px` composer floor.
- **Single-Source Primitives & Icons:** Controls compose `ui/primitives.rs`, `ui/icons.rs` (**58 monochrome SVGs**), `ui/brand_icon.rs` (**24 brand PNGs**), and `ui/context_menu.rs`. Pure-GPUI vector `MonolithIndicator` and `AgentLaunchEmblem` (`App::reduce_motion` safe, `0 idle` GPU draws).
- **Scroll Isolation:** Overlays (`StudioModal`, `StudioPopover`, `StudioContextMenu`, HUD/task/picker popovers) and docked side panes apply `.occlude()` + `.on_scroll(|_, _, cx| cx.stop_propagation())`.
- **Single-Process Idle Honesty:** Cold boot spawns 1 OS process with zero browser helper processes (`live_browser.rs` lazy-load invariant).
- **Live-or-Absent Honesty:** Every metric, count, diff stat, status, and trust badge derives strictly from live `RuntimeBridge` DTOs or is omitted.

---

## 2. Native GPUI Evaluation Methodology & Selectors

### Execution Stack
- **Primary Test Runner:** Native headless `#[gpui::test]` suite in `apps/skarn-gpui` executed via:
  ```powershell
  cargo test -p skarn-gpui --locked --target-dir target -j 2
  ```
- **Viewport Matrix:** Bounds and overflow sweeps cover compact, standard, and wide windows plus narrow-pane checks:
  - **Settings Modal Multi-Viewport Sweep:** `640×460` (compact), `900×620` (standard), `1280×800` (wide) across all tabs (`Providers | Workspace | Appearance | Updates`).
  - **Narrow Pane & Composer Checks:** `360px` width (`360×220` compact composer footer, `360×420` 200-char token / 30-line paste & GFM table floor, `360×420` explorer context menu).
  - **Scroll & Inspector Resize Window:** `1280×760` (`open_scroll_test_window`).
  - **Transcript & Question Card Windows:** `900×640` (`transcript.rs`), `640×360` / `640×260` (`question_card.rs`).
- **Theme Matrix:** All 3 mineral themes (`BasaltDark`, `AlabasterDaylight`, `CordieriteGalaxy`) tested for palette contrast, `MonolithIndicator` rendering (`reduce_motion` `false` and `true`), ANSI terminal mapping, diff distinctness, and layout parity.

### Grounded Element & Test Selectors

Use these exact IDs from `apps/skarn-gpui/src/` when writing or extending `#[gpui::test]` bounds/hit-test assertions:

| Selector ID | Binding Type | Module | Purpose |
|---|---|---|---|
| `composer-grounding-strip` | `.id(...)` | `composer.rs` | V1 Composer Workspace HUD container (`<Workspace> · <branch> ▾`, diff pill, task peek pill) |
| `composer-workspace-popover` | `.id(...)` | `composer.rs` | Viewport-clamped workspace & branch quick-action popover |
| `composer-ws-changes-row` | `.debug_selector(...)` | `composer.rs` | Live working-tree changes row routing to Inspector `Changes` |
| `composer-task-peek-pill` | `.debug_selector(...)` | `composer.rs` | Compact `● N/M` Active Task Peek trigger pill |
| `composer-tasks-popover` | `.id(...)` | `composer.rs` | Active Task Peek mini-popover (`composer-tasks-popover-scroll` inside) |
| `composer-tasks-open-inspector` | `.debug_selector(...)` | `composer.rs` | Link opening Inspector `Tasks` tab and collapsing mini-popover |
| `agents-right-inspector` | `.debug_selector(...)` | `inspector_pane.rs` | Docked Right Inspector root (`Agents \| Tasks \| Changes \| Files`) |
| `inspector-resize-handle` | `.debug_selector(...)` | `inspector_pane.rs` | `6px` drag-to-resize rail (double-click resets to `380px`) |
| `inspector-expand-btn` | `.debug_selector(...)` | `inspector_pane.rs` | Transient Expand/Restore toggle button |
| `live-thinking-tail-well` | `.debug_selector(...)` + `.id(...)` | `transcript.rs` | Non-collapsing 8-line live thinking tail well |
| `turn-work-trigger-<id>` | `.debug_selector(...)` | `transcript.rs` | Collapsed `TurnWorkSummary` toggle trigger |
| `agents-chat-drop-surface` | `.debug_selector(...)` | `main.rs` | Agents chat file/image drag-and-drop root |
| `studio-modal-surface` | `.id(...)` | `ui/primitives.rs` | Centered matte floating dialog card inside `StudioModal` |
| `appearance.auto_open_tasks_card` | `probe_card(...)` | `settings_modal.rs` | `StudioToggleRow` controlling auto-open of animated `Tasks` tab |
| `{scope}-th-row-{bi}` / `-th-{bi}-{ci}` / `-tr-{bi}-{ri}` / scroll id | `.debug_selector(...)` | `markdown.rs` | Horizontally scrollable GFM table header/cell/row/container bounds probes |

---

## 3. Eval Task Set (6 Representative GPUI Tasks)

Each task targets real files inside `apps/skarn-gpui/src/` and is issued identically to both eval arms with the §1 contract attached verbatim:

| # | Task | Target GPUI Files | Why Representative |
|---|---|---|---|
| **T1** | **Settings Workstation (`Providers \| Workspace \| Appearance \| Updates`)** | `settings_modal.rs` | Stresses `StudioModal` + `StudioToggleRow` density across `640×460`, `900×620`, and `1280×800`, Coding Planes + BYOK OS keyring honesty, `Startup mode` & `Check CLI Updates`, `local_only` privacy guards, theme switching, and `appearance.auto_open_tasks_card`. |
| **T2** | **Virtualized Transcript, Thinking Well & Tables** | `transcript.rs`, `markdown.rs`, `file_preview_pane.rs`, `diff_view.rs` | Stresses `ListState` + `FollowMode::Tail`, `50 ms` coalesced streaming, `MarkdownBlockCache`, native multi-block selection, `live-thinking-tail-well` stability across pre-tool narration, clickable file chips, and horizontally scrollable GFM tables at `360px`. |
| **T3** | **Rich Composer, Workspace HUD & QuestionCard** | `composer.rs`, `question_card.rs` | Stresses `360px` zero-overlap footer geometry, 200-char token / 30-line paste containment, Typora-style live Markdown + auto-fence `Ctrl+Z` revert, `PendingTextSnippet` chips, V1 Workspace HUD & Active Task Peek popovers, `Shift+Tab` Plan Mode, and `QuestionCard`. |
| **T4** | **Theme Token Foundation, Icons & Monolith Indicator** | `theme.rs`, `ui/primitives.rs`, `ui/icons.rs`, `ui/brand_icon.rs`, `ui/launch_emblem.rs`, `ui/context_menu.rs` | Stresses 3-theme mineral palettes, `Schibsted Grotesk` / `CommitMono` `tnum`, **58 monochrome SVGs**, **24 brand PNGs**, pure-GPUI `MonolithIndicator` + `AgentLaunchEmblem` (`reduce_motion` safe + seam contrast), WCAG 2.1 AA+ parity, and zero stray color literals outside `theme.rs`. |
| **T5** | **Resizable Right Inspector, Tasks & Docks** | `inspector_pane.rs`, `decisions_pane.rs`, `workflows_pane.rs`, `terminal_pane.rs` | Stresses `6px` drag-to-resize (`300px` min, `360px` composer floor, double-click `380px` reset), transient Expand/Restore without overwriting saved width, zero transcript rebuilds during resize, auto-opening animated `Tasks` tab, and mineral `vt100` ANSI palettes. |
| **T6** | **Dual-Window Shell, Navigation & Lazy Live Browser** | `titlebar.rs`, `sidebar.rs`, `explorer_pane.rs`, `git_pane.rs`, `code_editor.rs`, `command_palette.rs`, `image_preview_window.rs`, `live_browser.rs` | Stresses `40px` titlebar non-clipping, `Ctrl+K` / `Ctrl+P`, `ropey` multi-tab code editing, peer window lifecycle, scroll isolation across overlays/panes, and 1-process idle RAM with Live Browser closed. |

---

## 4. Objective Gates & Enforced Craft Invariants

### 4.1 Six Repository Verification Gates (CI & Local Parity)

Mirroring `.github/workflows/ci.yml` (`repo-gates`, `rust-core-linux`, `rust-gpui-windows`) using low-RAM `-j 2` concurrency locally:

| # | Gate | Command | Pass Condition |
|---|---|---|---|
| **1** | **Dependency Advisories & Licenses** | `cargo deny check` | Exit `0`; zero banned licenses or unsound advisories (e.g., `RUSTSEC-2026-0706` resolved via `git2 0.22`). |
| **2** | **Formatting** | `cargo fmt --all -- --check` | Exit `0`; zero formatting diffs across all 11 workspace members. |
| **3** | **Clippy (`-D warnings`)** | `cargo clippy -j 2 --workspace --all-targets --locked -- -D warnings` *(CI splits core on Linux and `skarn-gpui` on Windows)* | Exit `0`; zero compiler or clippy warnings. |
| **4** | **Test Suite (Core + 118 GPUI Tests)** | `cargo test -j 2 --workspace --locked` *(and `cargo test -p skarn-gpui --locked --target-dir target -j 2` for the 118 GPUI tests)* | Exit `0`; zero failures or regressions across all unit, async, and `#[gpui::test]` suites. |
| **5** | **Decision Hygiene** | `node .agents/skills/skarn-decision-invariants/scripts/check-decision-hygiene.mjs` | Exit `0`; decision/policy invariants intact. |
| **6** | **Supply-Chain & Legacy-Ref Gate** | `node .agents/skills/skarn-supply-chain-gate/scripts/check-legacy-refs.mjs --strict` | Exit `0`; zero P0 supply-chain hits and zero legacy brand leaks. |

*Companion release-metadata gate (`ci.yml` `repo-gates`):* `powershell -NoProfile -ExecutionPolicy Bypass -File scripts\check-release-metadata.ps1 -RequireChangelog` (must exit `0`).

### 4.2 Concrete Craft Invariants Already Enforced in Tests

| Invariant | Enforced Value / Behavior | Verified By (`apps/skarn-gpui/src/`) |
|---|---|---|
| **Monolith Seam Contrast (`AlabasterDaylight`)** | Pyrite seam vs `#161411` cleavage core achieves **`5.87:1`** rest / **`7.96:1`** peak (**`>= 5.8:1`**); automated test asserts `>= 4.5:1` across all 3 mineral themes + Alabaster's `1px` right hairline. | `ui/primitives.rs`: `monolith_palette_maintains_contrast_across_all_mineral_themes`, `cleavage_shear_cadence_and_travel_match_spec`, `monolith_indicator_renders_across_sizes_themes_and_states` |
| **3-Theme WCAG AA+ & Galaxy Luminance** | `ink_primary/ground >= 7.0`, `ink_bright/surface >= 7.0`, `ink_secondary/ground >= 4.5`, `ink_muted/ground >= 4.5`, `pyrite_ink/pyrite >= 4.5`; `CordieriteGalaxy` `lum(ground) < 0.02` & `lum(ink_bright) < 0.95`. | `theme.rs`: `all_three_mineral_themes_match_css_token_values`, `all_themes_meet_wcag_aa_contrast_invariants`, `studio_fonts_are_embedded_and_non_empty`, `chrome_and_radius_invariants_match_constitution` |
| **Zero Scroll Pass-Through** | Wheel events over `StudioModal`, `StudioPopover`, composer popovers, Right Inspector, and Left Sidebar never scroll the underlying transcript. | `main.rs`: `settings_modal_blocks_scroll_pass_through_to_transcript`, `composer_popovers_block_scroll_pass_through_to_transcript`, `inspector_and_sidebar_isolate_scroll_from_transcript` |
| **Zero Transcript Rebuilds During Inspector Drag-Resize** | Drag-resizing `inspector-resize-handle` or toggling `inspector-expand-btn` clamps to `[300px, max]` (`>= 360px` composer floor), resets to `380px` on double-click, preserves saved width, and keeps `splice_count` & `notify_count` unchanged with `FollowMode::Tail` intact. | `main.rs`: `inspector_resize_drag_clamps_bounds_and_double_click_resets`, `inspector_expand_toggle_widens_and_restores_without_crushing_composer` |
| **Zero Mid-Word Table Crushing at `360px`** | GFM tables preserve content-aware minimum column widths (`96px` / `140px` / `220px` floors) and scroll horizontally inside narrow panes. | `markdown.rs`: `markdown_table_in_narrow_inspector_preserves_min_column_widths`, `parses_gfm_tables_cleanly` |
| **`FollowMode::Tail` & Pre-Tool Narration Stability** | Streaming deltas coalesce at `50 ms`, timer ticks skip full list splices, earlier multi-block selection survives tail appends, and `live-thinking-tail-well` stays stably mounted across `CompactTail -> ExpandedSteps -> Collapsed` and pre-tool narration without body-prose flash. | `transcript.rs`: `tall_streaming_preserves_scroll_offset_and_timer_ticks_skip_splice`, `per_block_virtualization_and_tail_only_splice`, `scroll_smoothness_and_anchor_stability_while_streaming`, `live_thinking_header_cycles_compact_expanded_and_collapsed_without_zero_height`, `pre_tool_narration_keeps_compact_tail_well_stable_without_prose_flash`, `live_streaming_tail_delta_preserves_earlier_block_selection` |
| **Composer `360px` Safety, Smart Paste & HUD** | Zero footer overlap at `360px`, 200-char token / 30-line paste clipped inside envelope, auto-fence with 1-keystroke `Ctrl+Z` revert, HUD popover clamping/dismissal, and non-clipped Active Task Peek rows. | `composer.rs`: `compact_composer_footer_has_zero_overlap_at_360px`, `composer_200_char_token_and_30_line_paste_stay_inside_envelope`, `composer_smart_paste_auto_fences_large_guard_and_undo`, `workspace_hud_popover_clamps_to_viewport_and_dismisses_on_esc_and_outside_click`, `task_peek_pill_opens_mini_popover_and_collapses_when_inspector_tasks_open`, `workspace_hud_changes_row_opens_inspector_changes_and_closes_popover`, `task_popover_does_not_clip_top_row_under_header_or_overflow_horizontally` |
| **Settings Multi-Viewport Zero Overflow** | All tabs (`Providers \| Workspace \| Appearance \| Updates`) stay inside bounds at `640×460`, `900×620`, and `1280×800`, and `Updates` respects `local_only`. | `settings_modal.rs`: `settings_modal_all_tabs_zero_overflow_compact_and_standard`, `settings_updates_tab_renders_and_respects_local_only_and_prefs` |
| **Lazy Live Browser & Single-Process Honesty** | Zero browser helper processes on startup; `wry::WebView` instantiated only on explicit toggle with loopback guardrail and clean teardown. | `live_browser.rs`: `live_browser_enforces_guardrail_and_lazy_lifecycle_headlessly`, `viewport_presets_enforce_tablet_and_mobile_geometry`; `main.rs`: `g5_lazy_browser_bottom_dock_workflows_decisions_and_toasts_work_headlessly` |

### 4.3 Hard Pass/Fail Gate Summary (G1–G7)

An eval arm is **ineligible** on a task if any applicable gate fails:

| Gate | Check | Pass Condition |
|---|---|---|
| **G1 Build & Lint** | Gates 1–3 (`cargo deny`, `cargo fmt`, `cargo clippy -j 2 -D warnings`) | Exit `0`, zero warnings or advisories. |
| **G2 Hygiene & Legacy-Ref** | Gates 5–6 (`check-decision-hygiene.mjs`, `check-legacy-refs.mjs --strict`) + release metadata check | Exit `0`, zero P0 or legacy brand leaks. |
| **G3 Token & Primitive Fidelity** | Audit non-`theme.rs` modules for unapproved raw color literals; verify reuse of `ui/{primitives,icons,context_menu}.rs` | Zero stray literals outside `theme.rs` (excluding SVG definitions and tests). |
| **G4 Contrast & Luminance** | `theme.rs` + `ui/primitives.rs` monolith contrast & font/geometry unit tests | Exit `0`; `AlabasterDaylight` seam `>= 5.8:1` (`>= 4.5:1` test floor across all 3 themes). |
| **G5 Headless Bounds, Scroll & Resize** | All `#[gpui::test]` suites across `360px`, `640×460`, `900×620`, `1280×760`, `1280×800` | Exit `0`; zero overflow/overlap, zero scroll bleed, zero resize transcript rebuilds, zero table crushing. |
| **G6 Visual Screenshot Review** | Native Windows captures across all 3 mineral themes at compact & wide sizes | Crisp `1px` hairlines, zero clipped controls, legible `CommitMono` `tnum`, zero glow/blur/neon artifacts. |
| **G7 Full Test Suite & Idle Process Check** | Gate 4 (`118` `skarn-gpui` tests + core crates) + cold-boot `Get-Process skarn-gpui, msedgewebview2 -ErrorAction SilentlyContinue` | Exit `0`; strictly **1** `skarn-gpui` process, **0** idle browser helper processes (~80 MB baseline). |

---

## 5. Scored Dimensions (Loss Function, 0–100 Scale)

| Dim | Weight | What It Measures |
|---|---|---|
| **S1 Design Fidelity** | 25% | Adherence to the 3 mineral palettes (`theme.rs`), `#C9A24B` monolith brand identity, `1px` hairlines, concentric radii, `Schibsted Grotesk` + `CommitMono` `tnum`, and calm Workspace HUD / thinking-well grammar. |
| **S2 Craft & Architecture Hygiene** | 20% | Zero raw color literals outside `theme.rs`, clean reuse of `ui/{primitives,icons,brand_icon,launch_emblem,context_menu}.rs` (58 SVGs + 24 brand PNGs), zero clippy warnings, zero legacy refs, scroll isolation, 1-process idle discipline. |
| **S3 Accessibility & Ergonomics** | 20% | WCAG contrast margins across all 3 themes (incl. `>= 5.8:1` Alabaster monolith seam), `App::reduce_motion` safety, `360px` / `640×460` / `900×620` / `1280×800` safety, keyboard nav (`Ctrl+K`, `Ctrl+P`, `Ctrl+,`, `Shift+Tab`, `Esc`). |
| **S4 Functional Correctness** | 20% | All 6 repo gates & 118 GPUI tests green, live `RuntimeBridge` bindings, zero resize transcript rebuilds, `FollowMode::Tail` stability, dual-window & lazy Live Browser lifecycle intact. |
| **S5 Blind Visual Preference** | 15% | Context-free pairwise judge inspects unlabeled native GPUI screenshots of Arm A vs Arm B across all 3 mineral themes and chooses the stronger design. |

**Composite Score (per task, 0–100):**
$$\text{Composite} = 0.25 \cdot S_1 + 0.20 \cdot S_2 + 0.20 \cdot S_3 + 0.20 \cdot S_4 + 0.15 \cdot S_5$$

---

## 6. Eval Harness Protocol & Victory Bar

1. **Identical Task Brief:** Issue T1–T6 verbatim to both arms with §1 attached.
2. **Arm A — Skarn + GPUI Design System:** Agent works with `theme.rs`, `ui/` primitives, `SKARN_REDESIGN_SPEC.md`, and `skarn-craft-constitution` discipline.
3. **Arm B — Kimi K3.1 Pro Baseline:** `moonshotai/kimi-k3.1-pro` receives the same prompt without Skarn design-system injection (optional Arm B′ with §1 attached isolates system lift from base capability).
4. **Objective Gate Execution:** Run G1–G7 mechanically; record exact exit codes, test counts, contrast ratios, idle process count, and working-set RAM (MB).
5. **Blind Judging (S5):** Render real native `skarn-gpui` screenshots across all 3 mineral themes and viewport classes, strip arm identifiers, and collect majority verdicts from >= 3 fresh context-free judges.
6. **Numerical Victory Bar:** Across T1–T6, Skarn **beats** Kimi K3.1 Pro iff **all three** hold:
   - **Hard-gate sweep:** Skarn passes G1–G7 on **100%** of tasks (6/6).
   - **Composite margin:** Mean Skarn composite >= Mean Kimi composite **+ 10 points** (100 scale).
   - **Blind dominance:** Skarn wins **>= 60%** of blind pairwise S5 comparisons (ties = 0.5), with **zero** tasks where Kimi strictly dominates Skarn on hard gates.

---

## 7. Open Dependencies & Planned Eval Extensions

| # | Dependency | Impact | Mitigation |
|---|---|---|---|
| **D1** | **Kimi K3.1 Pro endpoint/credentials** | Required to execute Arm B baseline runs. | Configure endpoint and key prior to running head-to-head evals. |
| **D2** | **Automated native screenshot capture** | Needed for repeatable G6 / S5 captures across 3 themes and viewport classes. | Add a Windows desktop window-capture helper using seeded sample session state. |
| **D3** | **Locked cold-boot RAM ceiling** | Turns the ~80 MB idle observation into a strict automated regression bar for G7. | Capture cold-boot release-build private working set (MB) and fail regressions > 10%. |
| **D4** | **Judge variance (S5)** | Softest signal in the composite. | Use >= 3 independent context-free judges; keep S5 weight capped at `15%`. |
