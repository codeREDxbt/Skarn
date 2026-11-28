# Skarn IDE — Tactile Workstation Redesign & Figcraft Blueprint Specification (Pass 1)

> **Status:** Pass 1 Proposal — Awaiting Approval (Zero Product Code Modified)  
> **Scope:** Complete Workbench Shell, Settings & Trust Surfaces, Agent Conversation, Decision Inspector, Multi-Window Agents Workspace, and Craft Constitution v2  
> **Governing Contracts:** [.agents/skills/skarn-craft-constitution/SKILL.md](../.agents/skills/skarn-craft-constitution/SKILL.md), [.agents/skills/skarn-decision-invariants/SKILL.md](../.agents/skills/skarn-decision-invariants/SKILL.md), [SKARN_STAGE3_PLAN.md](SKARN_STAGE3_PLAN.md), [SKARN_STAGE4_PLAN.md](SKARN_STAGE4_PLAN.md)

---

## Executive Baseline & Environment Observations

### Codebase Audit Baseline (Measured)
- **Stylesheet Inventory:** `25` CSS files totaling `18,997` lines across `apps/skarn-desktop/frontend/src/` (`node .agents/skills/skarn-craft-constitution/scripts/css-audit.mjs --strict`, current exit code `0`):
  - `*-polish.css` files: `0`
  - `transition: all`: `0`
  - `glow/glass/grad/backdrop-filter` matches: `0`
  - Raw `px` `border-radius`: `0`
  - `!important` occurrences: `17` (`animations.css`: 4, `base.css`: 8, `dock.css`: 1, plus comment match in `shell.css`: 1; exact reduced-motion / canvas transparency rules)
- **Technical Debt Identified During Inspection:**
  1. **Broken Undefined CSS Variables in `styles/agent.css`:** Lines `2885`, `2890`, `3361`, `3394`, `3405`, `3532`, and `3533` reference `--ink-line`, `--ink-focus`, and `--ink-high`, none of which exist in `styles/tokens.css` (canonical tokens are `--ink-rule`, `--border-focus`, `--ink-hi`). Focus outlines and hover highlights on `.hero-composer-card`, `.composer-pill`, and `.composer-send-btn` currently drop silently.
  2. **Legacy `--c-*` Color Token Bloat (`styles/palette.css`):** `240+` auto-extracted `--c-*` utility variables remain in `:root`, referenced across `connect-modal.css` (`119`), `sidebar.css` (`18`), `editor.css` (`14`), `AgentPlanSpine.tsx` (`11`), `dock.css` (`6`), `agent.css` (`6`), `BotAvatar.tsx` (`5`), `ThinkingOrb.tsx` (`2`), `agent-attachments.css` (`1`), and `open-editors.css` (`1`). `theme-galaxy.css` does not override `--c-*`, breaking visual theme fidelity when Galaxy mode is active.
  3. **Hardcoded Colors in Multi-Window Agents Stylesheet:** `features/agents-workspace/agents-workspace.css` declares raw `#hex` and `rgba(...)` color literals (`#4ade80`, `#f87171`, `#f97316`, `#38bdf8`, `#fbbf24`) rather than semantic tokens.
  4. **WebView2 Raster Overhead in Agent Orb:** `features/agent/presence/ThinkingOrb.tsx` renders an inline SVG `<filter><feGaussianBlur /></filter>` halo (`#orb-glow-${size}`), violating flat non-glow rendering discipline and causing extra compositor raster passes.
  5. **Layout & Cognitive Friction:** Cramped `704px` settings dialog (`SettingsDialog.tsx` reusing `.cheatsheet` and narrow sidebar form widths `136px–140px`), overlapping/clipped chrome in `TitleBar.tsx` and `AgentHeader`, dual redundant empty welcome states between `AgentConversationSurface.tsx` and `AgentExecutionFeed.tsx`, and a flat 6-button wall in `ToolCard.tsx` pending approval gates.
- **Verification Snapshot (`apps/skarn-desktop/frontend`):**
  - `tsc --noEmit`: passed with zero TypeScript errors (`exit 0`).
  - `css-audit.mjs --strict`: passed baseline (`exit 0`, noting legacy `box-shadow` / gradient exceptions are not yet gated until Constitution v2 in Section B).
  - `vitest run` inside sandboxed Windows shell: blocked by sandbox `EPERM: operation not permitted, realpath '.../node_modules/vitest/dist/spy.js'` (`64` test files / unhandled worker errors). Full `npm test` execution in R1–R3 must be verified against unsandboxed/standard Vitest runs where filesystem `realpath` succeeds.
- **Figcraft Bridge Status:** Figcraft MCP / bridge is **not attached** in this runtime session (only the `t3-code` MCP server is active). Section A & C include an explicit **Figcraft Bridge Blueprint Table** so frames, component variants, Auto-Layout tracks, and Figma Variable collections can bind 1:1 when Figcraft is connected.

### Hard Engineering Invariants (Locked Across All Phases)
1. **Zero Backend / Protocol Drift:** No edits to Rust crates (`crates/*`, `src-tauri/*`), `bridge/bridge.ts` wire shapes, or `skarn-decision` security boundaries.
2. **Region-Strict Routing:**
   - **Left Activity Bar** = Project (`files`, `search`, `git`, `workflows`) + Modal Settings trigger (`⌘,`) + View focus shortcut. Never host `problems`, `decisions`, or `settings` inside `PrimarySidebar`.
   - **Bottom Dock** = Process (`problems`, `terminal`, `decisions`). Exact `BOTTOM_TABS` contract preserved (`shell-truth-routing.test.tsx`).
   - **Right Dock** = Task (`agent`).
   - **Settings** = Modal workstation dialog (`SettingsDialog` / `SettingsPanelView`).
3. **Live or Absent Honesty:** Every displayed status, metric, token counter, latency, diagnostic count, git badge, or lock indicator derives strictly from live backend DTOs or is absent. Zero fake charts or decorative unclickable buttons.
4. **Stage 3 & Stage 4 Trust Affordances Intact:**
   - 4 canonical permission modes (`Read-only`, `Ask before changes`, `Auto-edit`, `Full access` + `Shift+Tab`).
   - `"Rules in effect"` chip + untrusted-workspace skipped rule visibility.
   - Scoped `ToolCard` approvals with `High`/`Critical` persistent grant ceiling (`approval-risk-ceiling`).
   - `"Blocked"` policy badge (`data-testid="tool-blocked-badge"`) suppressed from synthetic `exit 1`.
   - Non-destructive 5-minute `AgentQuestionCard` countdown (`question-countdown`, `Pause`/`Resume`, `Unanswered, auto-continued`).
   - Per-turn `Undo turn` / `Reapply` checkpoints (`turn-checkpoint-${turn_id}`) + `checkpoint-conflict-dialog`.
   - `local_only` global + workspace privacy lock (`workspace-trust-card`, `local-only-card`, `effective-local-only-status`, `Blocked by local-only privacy mode`).
   - Write-only masked BYOK keys (`Jev`, `Gemini Decisions` + fail-closed Free-tier acknowledgment gate, `Custom`), Laya lifecycle (`Probe`, `Install`, `Self-Test`, `Rollback`, `Uninstall`), and full `BottomDock` `DecisionInspectorPanel` + isolated `A/B Eval`.
5. **Protected Test Hooks:** Preserve exact strings in `styles/tokens.css` required by `styles/font-scale.test.ts`, exact flex/overflow rules in `styles/dock.css` required by `styles/terminal-layout.test.ts`, strict zero-`#ffffff`/zero-`rgba(255,255,255)` + full base-key parity in `styles/theme-galaxy.css` required by `features/theme/galaxy.test.ts`, and all existing `data-testid` / `aria-label` / `role` hooks across tests.

---

## A. Visual Language & Tactile Material Physics

Skarn rejects blurry glassmorphism, ambient neon blooms, and flat SaaS cards. Its aesthetic is **Precision Hardware Machined Instrument**: anodized matte metal chassis (`Low`), laser-etched 1px architectural gridlines (`--grid-major`, `--grid-minor`), sunken milled wells for code/terminal/inputs (`--ink-well` / `--ink-canvas`), and raised tactile keycaps (`--elev-key`) with directional overhead specular catchlights (`--bevel-top`).

### A.1 Five-Step Surface Ladder & Verified Contrast (Dark, Galaxy, Daylight)

Each theme establishes monotonic physical depth from overhead top-lit illumination (`-90deg` light source):

#### 1. Skarn Dark (`skarn-dark` / `:root` default — Machined Obsidian Slate)
| Surface / Ink Role | CSS Token | Hex | OKLCH | Physical Layer |
|---|---|---|---|---|
| **Step 0: Recessed Well** | `--ink-well` | `#090a0d` | `oklch(14.5% 0.007 270)` | Inputs, segmented troughs, composer well, terminal viewport floor |
| **Step 1: Editor Canvas** | `--ink-canvas` | `#0e1015` | `oklch(17.3% 0.011 268)` | Active CodeMirror editing plane, active editor tab cap |
| **Step 2: Machined Chassis** | `--ink-low` | `#14171e` | `oklch(20.5% 0.015 267)` | TitleBar, ActivityBar, Sidebar, BottomDock, AgentDock, StatusBar |
| **Step 3: Raised Card** | `--ink-mid` | `#1b1f28` | `oklch(23.9% 0.018 266)` | ToolCard, WorkflowCard, Settings cards, Decision cards, Composer shell |
| **Step 4: Tactile Key / Control** | `--surface-3` | `#222733` | `oklch(27.3% 0.023 267)` | Resting raised buttons, chips, segmented thumbs, hovered rows |
| **Step 5: Floating Deck** | `--surface-floating` | `#1d222c` | `oklch(25.1% 0.020 264)` | CommandPalette, SettingsDialog, ConnectModal, Trace Popover, Menus |
| **Gridline Major / Minor / Cross** | `--grid-major` / `--grid-minor` / `--grid-intersect` | `#2a3140` / `#1f2430` / `#3b4457` | `31.3%` / `26.1%` / `38.6%` L | Primary pane seams / internal dividers / T-junction ticks |
| **Text: Bright / Default** | `--fg-bright` / `--fg-default` | `#f2f4f8` / `#dce1ea` | `96.7%` / `90.9%` L | Primary headers & focused code / standard body copy |
| **Text: Muted / Faint** | `--fg-muted` / `--fg-faint` | `#9ea7b8` / `#8892a4` | `72.7%` / `65.8%` L | Secondary labels / timestamps, metadata, line numbers |
| **Focus & Semantic** | `--border-focus` / `--ok` / `--warn` / `--err` / `--info` | `#7aa2f7` / `#34d399` / `#fbbf24` / `#f87171` / `#60a5fa` | — | Keyboard focus ring & semantic telemetry |

**Verified Dark WCAG Contrast:**
- `--fg-default` on `--ink-canvas`: **`14.50:1`** | `--ink-low`: **`13.66:1`** | `--ink-mid`: **`12.57:1`** | `--surface-3`: **`11.38:1`**
- `--fg-bright` on `--ink-mid`: **`14.98:1`** (`lum = 0.9036`)
- `--fg-muted` on `--ink-low`: **`7.41:1`** | `--ink-mid`: **`6.81:1`**
- `--fg-faint` on `--ink-canvas`: **`6.07:1`** | `--ink-low`: **`5.72:1`** | `--ink-mid`: **`5.26:1`**
- `--border-focus` on `--ink-canvas`: **`7.56:1`** | `--ink-low`: **`7.12:1`** | `--ink-mid`: **`6.55:1`**
- `--grid-major` (`--ink-hi`) over `--ink-low`: **`1.38:1`** (`>= 1.3:1`)
- Status inks on `--ink-low`: `--ok` **`9.33:1`**, `--warn` **`10.74:1`**, `--err` **`6.48:1`**, `--info` **`7.05:1`**

---

#### 2. Galaxy (`[data-theme="galaxy"]` — Nebula Precision Indigo)
> **Contract Invariant (`galaxy.test.ts`):** Must declare **zero** `#ffffff` and **zero** `rgba(255, 255, 255, ...)` literals anywhere in `theme-galaxy.css`, keep `lum(--ink-canvas) < 0.02`, keep `lum(--fg-bright) < 0.95`, and re-declare every property from `:root` in `tokens.css`. All bevel highlights use tinted lavender (`rgba(230, 227, 245, ...)`).

| Surface / Ink Role | CSS Token | Hex | OKLCH |
|---|---|---|---|
| **Step 0: Recessed Well** | `--ink-well` | `#030208` | `oklch(9.5% 0.023 292)` |
| **Step 1: Editor Canvas** | `--ink-canvas` | `#05040d` | `oklch(11.6% 0.024 289)` (`lum = 0.00148 < 0.02`) |
| **Step 2: Machined Chassis** | `--ink-low` | `#0b0917` | `oklch(15.1% 0.030 289)` |
| **Step 3: Raised Card** | `--ink-mid` | `#131024` | `oklch(18.8% 0.040 289)` |
| **Step 4: Tactile Key / Control** | `--surface-3` | `#1b1732` | `oklch(22.5% 0.051 288)` |
| **Step 5: Floating Deck** | `--surface-floating` | `#161229` | `oklch(20.1% 0.045 290)` |
| **Gridline Major / Minor / Cross** | `--grid-major` / `--grid-minor` / `--grid-intersect` | `#2c254d` / `#1b1633` / `#3f356b` | `29.4%` / `22.3%` / `36.8%` L |
| **Text: Bright / Default** | `--fg-bright` / `--fg-default` | `#edeafc` / `#dcd7f2` | `94.5%` / `89.1%` L (`lum(bright) = 0.8388 < 0.95`) |
| **Text: Muted / Faint** | `--fg-muted` / `--fg-faint` | `#a9a1ca` / `#8e86b0` | `73.0%` / `64.2%` L |
| **Focus & Semantic** | `--border-focus` / `--ok` / `--warn` / `--err` / `--info` | `#a78bfa` / `#4ade80` / `#fbbf24` / `#fb7185` / `#93c5fd` | — |

**Verified Galaxy WCAG Contrast:**
- `--fg-default` on `--ink-canvas`: **`14.61:1`** | `--ink-low`: **`14.12:1`** | `--ink-mid`: **`13.35:1`** | `--surface-3`: **`12.38:1`**
- `--fg-bright` on `--ink-mid`: **`15.77:1`** | `--fg-muted` on `--ink-low`: **`8.11:1`**, `--ink-mid`: **`7.66:1`**
- `--fg-faint` on `--ink-canvas`: **`6.01:1`** | `--ink-low`: **`5.81:1`** | `--ink-mid`: **`5.49:1`**
- `--border-focus` on `--ink-canvas`: **`7.49:1`** | `--ink-low`: **`7.24:1`** | `--ink-mid`: **`6.85:1`**
- `--grid-major` (`--ink-hi`) over `--ink-low`: **`1.39:1`** (`>= 1.3:1`)
- Status inks on `--ink-low`: `--ok` **`11.31:1`**, `--warn` **`11.80:1`**, `--err` **`7.32:1`**, `--info` **`10.93:1`**

---

#### 3. Skarn Daylight (`[data-theme="light"]` — Anodized Bead-Blasted Aluminum)
On overhead-lit anodized aluminum, **recessed wells** are cool shaded slate (`#dfe4ed`) with upper inner lip shadows, the **chassis** is matte satin silver (`#eaedf3`), **code canvas** sits cleanly recessed behind a crisp mineral perimeter at `#f8f9fb`, and **raised tactile keycaps / active cards** sit crisply above at `#f5f7fa` / `#ffffff` catching pure overhead highlights with grounded contact shadows.

| Surface / Ink Role | CSS Token | Hex | OKLCH |
|---|---|---|---|
| **Step 0: Recessed Well** | `--ink-well` | `#dfe4ed` | `oklch(91.8% 0.013 262)` |
| **Step 1: Editor Canvas (Recessed Paper-Mineral)** | `--ink-canvas` | `#f8f9fb` | `oklch(98.2% 0.003 265)` |
| **Step 2: Machined Chassis** | `--ink-low` | `#eaedf3` | `oklch(94.6% 0.009 265)` |
| **Step 3: Raised Card** | `--ink-mid` | `#f5f7fa` | `oklch(97.5% 0.005 258)` |
| **Step 4: Tactile Key / Control** | `--surface-3` | `#ffffff` | `oklch(100.0% 0.000 0)` |
| **Step 5: Floating Deck** | `--surface-floating` | `#ffffff` | `oklch(100.0% 0.000 0)` |
| **Gridline Major / Minor / Cross** | `--grid-major` / `--grid-minor` / `--grid-intersect` | `#c5cddb` / `#dce1eb` / `#9aa6b8` | `84.6%` / `90.9%` / `72.2%` L |
| **Text: Bright / Default** | `--fg-bright` / `--fg-default` | `#0f1218` / `#1b202b` | `18.2%` / `24.4%` L |
| **Text: Muted / Faint** | `--fg-muted` / `--fg-faint` | `#485263` / `#5a6476` | `43.6%` / `50.1%` L |
| **Focus & Semantic** | `--border-focus` / `--ok` / `--warn` / `--err` / `--info` | `#1d4ed8` / `#137333` / `#8a5300` / `#b91c1c` / `#1d4ed8` | — |

**Verified Daylight WCAG Contrast:**
- `--fg-default` on `--ink-canvas`: **`15.48:1`** | `--ink-low`: **`13.90:1`** | `--ink-mid`: **`15.19:1`** | `--surface-3`: **`16.30:1`**
- `--fg-bright` on `--ink-mid`: **`17.47:1`** (`lum = 0.006`)
- `--fg-muted` on `--ink-low`: **`6.73:1`** | `--ink-mid`: **`7.35:1`**
- `--fg-faint` on `--ink-canvas`: **`5.66:1`** | `--ink-low`: **`5.09:1`** | `--ink-mid`: **`5.56:1`**
- `--border-focus` on `--ink-canvas`: **`6.36:1`** | `--ink-low`: **`5.71:1`** | `--ink-mid`: **`6.24:1`**
- `--grid-major` (`--ink-hi`) over `--ink-low`: **`1.36:1`**
- Status inks on `--ink-low`: `--ok` **`5.08:1`**, `--warn` **`5.40:1`**, `--err` **`5.52:1`**, `--info` **`5.71:1`**

---

### A.2 Architectural Gridline & Spatial Rhythm System

Every visible region is carved out of a single `4px` / `8px` orthogonal plane (`--space-1: 4px`, `--space-2: 8px`, `--space-3: 12px`, `--space-4: 16px`, `--space-5: 24px`, `--space-6: 32px`). Zero overlapping border doubling.

1. **Gridline Tokens (`tokens.css` -> remapped in `palette.css` & `theme-galaxy.css`):**
   - `--grid-major`: `1px solid` structural seams defining shell boundaries (`TitleBar` bottom edge, `ActivityBar` right edge, `PrimarySidebar` right edge, `BottomDock` top edge, `AgentDock` left edge, `StatusBar` top edge). Also keeps alias `--ink-hi: var(--grid-major)` so existing components remain consistent.
   - `--grid-minor`: `1px solid` internal divisions (`EditorBreadcrumbs` bottom edge, `ToolCard` header/body/footer rules, `DecisionInspectorPanel` table row dividers, `AgentComposer` footer divider, Settings group rows). Aliased with `--ink-rule: var(--grid-minor)`.
   - `--grid-intersect`: Highlights pane T-junction intersections (`8px × 8px` corner crossbars inside `.dock-resizer` / `.sidebar-resizer` / split headers) on hover/drag so panes snap with hardware drafting precision.
2. **Subpixel & Windows DPI Discipline (100% / 125% / 150% DPI):**
   - Maintain single-sided pane borders (`border-right`, `border-bottom`, `border-top` assigned per owning shell cell in `ShellGrid`) rather than full-box borders on adjacent panels, avoiding `2px` seam mud at fractional DPI.
   - Standard pane heights stick strictly to `4px` multiples: TitleBar `36px`, EditorTabBar `36px`, DockTabBar `36px`, Breadcrumbs `28px`, List Rows `28px`, StatusBar `24px`, ActivityBar width `48px`.
3. **Tabular Numeric Discipline (`tabular-nums`):**
   - Enforce `font-variant-numeric: tabular-nums; font-feature-settings: "tnum" 1;` via a dedicated `.tabular-nums` utility / CSS class rules on: CodeMirror gutter line numbers, `StatusBar` cursor Ln/Col & workspace telemetry, `EditorTabBar` dirty counts, Git +/- diff stats, `ProblemsPanel` error/warn tallies, `AgentQuestionCard` `4:59` countdown, `ToolCard` execution latency, `DecisionInspectorPanel` trace timestamps / confidence `%` / token counts / `$0.0000` cost / `A/B Eval` confusion matrix & ECE / `p50`/`p95` latencies, and `AgentExecutionFeed` turn metrics.

---

### A.3 Closed Neumorphic Elevation & Bevel Tokens (WebView2 60fps Safe)

To keep dark and daylight hardware surfaces razor-sharp in Windows WebView2 with **zero compositor blur lag** over CodeMirror 6 and xterm.js:
- **Shadow Blur Ceiling:** Maximum box-shadow blur radius is `6px` for inline controls/cards and `24px` (paired with crisp `1px` border) for non-scrolling floating modals.
- **Zero Scroll-Row Shadows:** Virtualized / high-frequency scrolling rows (`.cm-line`, `.file-tree-row`, `.problem-row`, `.trace-list-row`, xterm cells) use flat token fills + `--grid-minor` 1px borders—never `box-shadow`.
- **Closed Token Set in `tokens.css` (plus full theme remaps in `theme-galaxy.css` & `palette.css`):**

```css
/* === Closed Elevation & Tactile Bevel System (tokens.css :root / Dark) === */
--bevel-top: inset 0 1px 0 rgba(235, 240, 250, 0.08);
--bevel-inset: inset 0 1px 2px rgba(0, 0, 0, 0.62), inset 0 -1px 0 rgba(235, 240, 250, 0.05);

--elev-well: var(--bevel-inset);
--elev-key: var(--bevel-top), 0 1px 2px rgba(0, 0, 0, 0.52), 0 2px 4px -1px rgba(0, 0, 0, 0.34);
--elev-key-hover: inset 0 1px 0 rgba(235, 240, 250, 0.13), 0 2px 3px rgba(0, 0, 0, 0.56), 0 3px 6px -1px rgba(0, 0, 0, 0.38);
--elev-key-active: inset 0 2px 3px rgba(0, 0, 0, 0.68), inset 0 -1px 0 rgba(235, 240, 250, 0.04);
--elev-card: var(--bevel-top), 0 1px 3px rgba(0, 0, 0, 0.44);
--elev-floating: inset 0 1px 0 rgba(235, 240, 250, 0.09), 0 12px 24px -6px rgba(0, 0, 0, 0.64), 0 4px 8px -2px rgba(0, 0, 0, 0.42);
```

```css
/* === Galaxy Theme Remap (theme-galaxy.css [data-theme="galaxy"]) === */
/* Note: strictly NO #ffffff or rgba(255,255,255) per galaxy.test.ts */
--bevel-top: inset 0 1px 0 rgba(230, 227, 245, 0.09);
--bevel-inset: inset 0 1px 2px rgba(3, 2, 8, 0.72), inset 0 -1px 0 rgba(230, 227, 245, 0.05);

--elev-well: var(--bevel-inset);
--elev-key: var(--bevel-top), 0 1px 2px rgba(3, 2, 8, 0.62), 0 2px 4px -1px rgba(3, 2, 8, 0.42);
--elev-key-hover: inset 0 1px 0 rgba(230, 227, 245, 0.14), 0 2px 3px rgba(3, 2, 8, 0.66), 0 3px 6px -1px rgba(3, 2, 8, 0.46);
--elev-key-active: inset 0 2px 3px rgba(3, 2, 8, 0.76), inset 0 -1px 0 rgba(230, 227, 245, 0.04);
--elev-card: var(--bevel-top), 0 1px 3px rgba(3, 2, 8, 0.54);
--elev-floating: inset 0 1px 0 rgba(230, 227, 245, 0.10), 0 12px 24px -6px rgba(3, 2, 8, 0.72), 0 4px 8px -2px rgba(3, 2, 8, 0.48);
```

```css
/* === Daylight Theme Remap (palette.css [data-theme="light"]) === */
--bevel-top: inset 0 1px 0 rgba(255, 255, 255, 0.92);
--bevel-inset: inset 0 1px 2px rgba(15, 23, 42, 0.12), inset 0 -1px 0 rgba(255, 255, 255, 0.85);

--elev-well: var(--bevel-inset);
--elev-key: var(--bevel-top), 0 1px 2px rgba(15, 23, 42, 0.10), 0 2px 4px -1px rgba(15, 23, 42, 0.06);
--elev-key-hover: inset 0 1px 0 rgba(255, 255, 255, 1), 0 2px 4px rgba(15, 23, 42, 0.12), 0 3px 6px -1px rgba(15, 23, 42, 0.08);
--elev-key-active: inset 0 1px 3px rgba(15, 23, 42, 0.18), inset 0 -1px 0 rgba(255, 255, 255, 0.72);
--elev-card: var(--bevel-top), 0 1px 2px rgba(15, 23, 42, 0.08);
--elev-floating: inset 0 1px 0 rgba(255, 255, 255, 0.95), 0 12px 24px -6px rgba(15, 23, 42, 0.16), 0 4px 8px -2px rgba(15, 23, 42, 0.08);
```

**Physical Button & Well Grammar:**
- **Raised Keycap (`.skarn-btn`, `.tool-allow-once`, `.mode-pill`, `.settings-action-btn`):** `background: var(--surface-3); border: 1px solid var(--grid-major); box-shadow: var(--elev-key);` -> Hover: `--elev-key-hover` -> Active (`:active`): `transform: translateY(1px); box-shadow: var(--elev-key-active);` (snappy `80ms` tactile keystroke travel!).
- **Primary Keycap (Send / Save / Install / Allow Once):** Inverted crisp fill (`background: var(--fg-bright); color: var(--ink-well);` in Dark/Galaxy, `background: var(--fg-bright); color: var(--surface-3);` in Daylight) with crisp outer bezel and `:active` depression—standing out cleanly against subtle monochrome controls without rainbow slop.
- **Recessed Well (`<input>`, `<textarea>`, `.search-well`, `.composer-well`, `.terminal-view`, `.code-canvas-frame`):** `background: var(--ink-well); border: 1px solid var(--grid-major); box-shadow: var(--elev-well);` -> `:focus-within` shifts border strictly to `var(--border-focus)` with crisp `1px` outer halo (`outline: 2px solid var(--border-focus); outline-offset: -1px;`).

---

### A.4 Typography, Font Scaling & Semantic Accent Restraint

- **Font Pairing (Self-Hosted TTFs in `/fonts/`):**
  - **UI & Headings:** `'Space Grotesk'` (`400`, `500`, `600`) — clean geometric grotesk suited to precision instrument UIs.
  - **Code, Trace IDs, Keycaps, Numeric Readouts:** `'JetBrains Mono'` (`400`, `500`) — tall x-height, unambiguous `0/O`, `1/l/I` glyphs.
- **Linear Font-Scale Lock (`font-scale.test.ts` preserved):**
  - Keep exact `--font-scale: 1;`, `--type-xs: calc(11px * var(--font-scale));`, `--type-md: calc(13px * var(--font-scale));`, `--type-xxl-lh: calc(32px * var(--font-scale));`, `:root[data-font-scale="large"]`, and `:root[data-font-scale="x-large"]` in `styles/tokens.css`.
- **Semantic Accent Restraint Rule:**
  - The workbench chassis, navigation chrome, buttons, and cards remain **achromatic / ultra-low-chroma** (`C <= 0.03` in Dark/Daylight, `C <= 0.07` in Galaxy).
  - High-saturation color appears **only** to communicate actionable truth:
    1. **Git Status:** Added (`--ok`), Modified (`--info` / `--warn`), Deleted (`--err`), Conflict (`--warn`).
    2. **Diagnostics:** Error (`--diag-err`), Warning (`--diag-warn`), Info (`--diag-info`).
    3. **Risk & Security Gates:** `Low` (`--fg-muted` neutral), `Medium` (`--warn` tint), `High` / `Critical` (`--err` border + crisp ink + shield glyph), `Blocked` policy rejection (`--err` solid rim badge).
    4. **Runtime State:** Laya `Ready` (`--ok`), `Installing` (`--info`), `Failed` (`--err`), Gemini Free-Tier Warning (`--warn`), `local_only` Lock (`--ok` shield lock).
  - **Purge Legacy Tokens:** Migrate every `var(--c-*)` and all broken `--ink-line` / `--ink-focus` / `--ink-high` refs onto canonical tokens (`--ink-*`, `--grid-*`, `--tint-*`, `--fg-*`, `--ok/--warn/--err/--info`).

---

### A.5 Micro-Motion Grammar & Accessibility

- **Timing Hierarchy:**
  - **Keyboard Navigation & Direct Selection (`--dur-instant: 0ms`):** Tab switching, CommandPalette cursor movement, FileTree row selection, `Shift+Tab` mode switch, `Esc` modal dismiss — **instantaneous (`0ms`)**.
  - **Tactile Press (`--dur-press: 80ms`, `--ease-out`):** `transform: translateY(1px)` on raised buttons/pills only.
  - **Hover Color / Border Feedback (`--dur-hover: 120ms`):** Background & border color transitions only (never `transition: all`).
  - **Modal, Drawer & Disclosure Motion (`--dur-panel: 200ms`, `--ease-out: cubic-bezier(0.22, 1, 0.36, 1)`):** `SettingsDialog`, `ConnectModal`, `CommandPalette`, `DecisionTraceDrawer`, `ToolCard` body expand — strictly `opacity` + `transform: translateY(4px) scale(0.99)`.
- **Reduced Motion Contract:** Preserve `@media (prefers-reduced-motion: reduce)` and `:root[data-reduced-motion="true"]` forcing `--dur-press: 0ms; --dur-hover: 0ms; --dur-panel: 0ms; --motion-loops: 0;`, disabling any looping orb or pulse animations.

---

### A.6 Figcraft Bridge Blueprint Mapping (Ready for Bridge Mode)

When connected to Figcraft in Bridge Mode, map the Figma file (`Skarn-IDE-Workstation-v2.fig`) with these exact collections and frame topology:

| Figcraft Node / Collection | Binding in Skarn Codebase | Auto-Layout / Constraint Spec |
|---|---|---|
| **Variable Collection: `Skarn/Color`** (Modes: `Dark`, `Galaxy`, `Daylight`) | `styles/tokens.css`, `theme-galaxy.css`, `palette.css` | 1:1 token names (`ink-well`, `ink-canvas`, `ink-low`, `ink-mid`, `surface-3`, `surface-floating`, `grid-major`, `grid-minor`, `grid-intersect`, `fg-*`, `ok/warn/err/info`) |
| **Effect Styles: `Skarn/Elevation`** | `--elev-well`, `--elev-key`, `--elev-key-hover`, `--elev-key-active`, `--elev-card`, `--elev-floating` | Inner shadows mapped to `--bevel-top` / `--bevel-inset`; drop shadows clamped `blur <= 6px` inline, `24px` floating |
| **Variable Collection: `Skarn/Metrics`** | `--space-0..6`, `--radius-0/1/2/pill`, `--type-xs..xxl` | `4px` base grid, fixed `0/2/4px/999px` radii, `--font-scale` numeric multiplier |
| **Frame `01-Workbench/1440x900`** | `ShellGrid.tsx` | 7 CSS Grid regions: TitleBar `36px` H, ActivityBar `48px` W, PrimarySidebar `264px` W, EditorCanvas flex, BottomDock `240px` H, AgentDock `420px` W, StatusBar `24px` H |
| **Frame `02-Settings/Workstation-920x680`** | `SettingsDialog.tsx` + `SettingsPanelView.tsx` | 2-column Auto-Layout (`200px` Nav Rail + `1fr` Scroll Canvas), gap `16px`, padding `24px` |
| **Frame `03-Agent-Trust/Components`** | `AgentComposer`, `ToolCard` (9 variants: `running`, `needs-approval`, `blocked`, `low/med/high/crit`), `AgentQuestionCard`, `DecisionInspectorPanel` | Stacked Auto-Layout `gap: 8px`, `tabular-nums` enabled on all numeric nodes |

---

## B. Craft Constitution v2 Amendment

The existing constitution in `.agents/skills/skarn-craft-constitution/` bans `--glow-`, `--glass-`, `--grad-`, `backdrop-filter`, `linear-gradient`, `radial-gradient`, `transition: all`, `*-polish.css`, and raw-px `border-radius`, **but** does not yet inspect raw ad-hoc `box-shadow` literals or gate `bannedEffects` cleanly under `--strict`.

### B.1 Exact Amendment Rules (`SKILL.md` + `craft-rules.md` + `css-audit.mjs`)

1. **Elevation Token Firewall (`box-shadow`):**
   - **Rule:** Feature and shell stylesheets (`shell.css`, `agent.css`, `dock.css`, `sidebar.css`, `editor.css`, `connect-modal.css`, `onboarding.css`, `cheatsheet.css`, feature `.css`) **must never** declare raw literal `box-shadow` coordinates/alphas. Only `box-shadow: var(--elev-*)`, `box-shadow: var(--bevel-*)`, or `box-shadow: none` are legal.
   - **Canonical Definitions Only:** Concrete `box-shadow` / multi-shadow definitions live **exclusively** inside `--elev-*` and `--bevel-*` custom property declarations in `styles/tokens.css`, `styles/palette.css` (`[data-theme="light"]`), and `styles/theme-galaxy.css` (`[data-theme="galaxy"]`).
   - **Strict Exit:** Any raw `box-shadow` outside those 3 token files triggers exit code `1` under `css-audit.mjs --strict`.
2. **Surface Gradient Guard (`linear-gradient` / `radial-gradient` / Glow / Glass):**
   - `--glow-*`, `--glass-*`, `--grad-*`, and `backdrop-filter` remain **unconditionally banned** (`exit 1` under `--strict` everywhere, including `tokens.css`).
   - `linear-gradient` and `radial-gradient` are **banned (`exit 1` under `--strict`)** in all stylesheets except approved named `--surface-*` / `--bevel-*` tokens inside `tokens.css`, `palette.css`, and `theme-galaxy.css` (and in practice Skarn's v2 material ladder prefers flat machined fills + `--bevel-top` inset edges over CSS gradients for crispest subpixel rendering).
3. **Strict Gate Upgrade (`--strict` in `css-audit.mjs`):**
   - Currently `if (strict && ...)` checks only `polishFiles`, `transitionAll`, and `rawRadius`—omitting `bannedEffects`!
   - **Constitution v2 `--strict` gate fails (`process.exit(1)`) on any nonzero count of:**
     - `polishFiles.length > 0`
     - `totalTransAll > 0`
     - `totalRawRadius > 0`
     - `totalBannedEffects > 0`
     - `totalRawBoxShadow > 0`
   - Also emit informational telemetry in audit output for `legacyCTokens` (`var(--c-*)`) and `!important` count (`<= 12` allowed strictly in `base.css`/`animations.css` reduced-motion blocks + xterm/CodeMirror canvas resets; `R3` adds `strictNoLegacyC` flag once migration hits `0`).

### B.2 Proposed Exact Update to `.agents/skills/skarn-craft-constitution/scripts/css-audit.mjs`

```js
// Replacement audit rules inside scanFile(filePath, root) -> css-audit.mjs v2
const relPath = path.relative(root, filePath).replace(/\\/g, '/');
const isTokenSheet = [
  'styles/tokens.css',
  'styles/palette.css',
  'styles/theme-galaxy.css',
].includes(relPath);

lines.forEach((line, i) => {
  const ln = i + 1;
  const trimmed = line.trim();
  if (trimmed.startsWith('/*') || trimmed.startsWith('*')) return;

  if (/transition\s*:\s*all\b/i.test(line)) findings.transitionAll.push(ln);

  // Unconditionally banned effects everywhere
  if (/(--glow-|--glass-|--grad-|backdrop-filter)/i.test(line)) {
    findings.bannedEffects.push(ln);
  }

  // Gradients banned everywhere EXCEPT approved --surface-* / --bevel-* tokens in token sheets
  if (/(linear-gradient|radial-gradient)/i.test(line)) {
    const approvedSurfaceToken =
      isTokenSheet && /^\s*--(surface|bevel)-[a-z0-9-]+\s*:/.test(line);
    if (!approvedSurfaceToken) findings.bannedEffects.push(ln);
  }

  // Raw box-shadow banned outside token sheets; non-token sheets must use var(--elev-*) / var(--bevel-*) / none
  if (/box-shadow\s*:/i.test(line)) {
    const usesToken =
      /box-shadow\s*:\s*(none|var\(--(elev|bevel)-[a-z0-9-]+\))\s*;?$/i.test(trimmed);
    if (!usesToken) findings.rawBoxShadow.push(ln);
  }
  if (isTokenSheet && /^\s*--[a-z0-9-]+\s*:.*\b\d+px\b.*\brgba?\(/i.test(line)) {
    const approvedShadowToken = /^\s*--(elev|bevel)-[a-z0-9-]+\s*:/.test(line);
    if (!approvedShadowToken) findings.rawBoxShadow.push(ln);
  }

  if (/border-radius\s*:\s*[1-9]\d*px\b/i.test(line) && !line.includes('var(--')) {
    findings.rawRadius.push(ln);
  }
  if (/var\(--c-/i.test(line)) findings.legacyCTokens += 1;
  if (/!important\b/i.test(line)) findings.important += 1;
});
```

Under `--strict`:
```js
if (
  strict &&
  (polishFiles.length > 0 ||
    totalTransAll > 0 ||
    totalRawRadius > 0 ||
    totalBannedEffects > 0 ||
    totalRawBoxShadow > 0)
) {
  console.error('CSS Audit STRICT gate failed.');
  process.exit(1);
}
```
> Note: We will also run `css-audit.mjs --strict` across `.ts`/`.tsx` inline style props via a companion check (`var(--c-`, hardcoded `boxShadow`) during R2/R3 verification so TSX SVGs (`ThinkingOrb.tsx`, `BotAvatar.tsx`, `AgentPlanSpine.tsx`) stay equally clean.

---

## C. Component-by-Component UX & Visual Redesign Blueprint

### C.1 Workbench Shell (`TitleBar`, `ActivityBar`, `PrimarySidebar`, `EditorRegion`, `BottomDock`, `StatusBar`, Overlays)

| Component / Files | Current UX & Visual Friction | Tactile & Architectural Redesign | Preserved Contracts |
|---|---|---|---|
| **`TitleBar`** (`layout/TitleBar.tsx`, `styles/shell.css`) | Packs brand, menus, search, workspace pill, git pill, `SubagentPets`, 3-way view switcher, Agents button, notifications, and window controls into `32px`; overlaps & aggressively drops pills `<=1100px`. | Elevate to clean `36px` machined bezel (`--ink-low`, bottom `--grid-major`). **3-zone CSS Grid:** Left (`SkarnMark` + Menus), Center (recessed `340px` search command bar `--elev-well` + `⌘P` keycap `--elev-key`), Right (machined 3-segment mode track `Agent · Split · Editor` inside `--elev-well` with raised `--elev-key` active thumb + `Agents Window` tactile key + `Notification` bell + crisp window chrome). Move duplicate workspace/git strings out of TitleBar center clutter (`StatusBar` already holds canonical project telemetry) so `< 1000px` never clips! | Keeps 3-way `agent \| split \| editor` view mode switch, `SubagentPets` live indicator, `NotificationCenter`, and command search trigger. |
| **`ActivityBar`** (`layout/ActivityBar.tsx`, `styles/shell.css`) | Flat rail with thin border-left active marker; small hit affordance when toggling back to Agent or opening Settings. | `48px` anodized vertical spine (`--ink-low`, right `--grid-major`). Group **Project tools** (`Files`, `Search`, `Git`, `Workflows`) as crisp `36×36px` hardware keys separated by `--grid-minor` divider from bottom **Workstation utilities** (`Agent Focus`, `Settings ⌘,`). Active tool rests depressed (`--ink-well` + `--elev-well` + `2px` crisp `--fg-bright` left notch); inactive keys sit flush and raise gently on hover (`--elev-key-hover`). | Region-strict routing: Project views only (`files`, `search`, `git`, `workflows`), `settings` opens modal (`SettingsDialog`). |
| **`PrimarySidebar`** (`layout/PrimarySidebar.tsx`, `features/sidebar/*`, `styles/sidebar.css`) | Uniform flat list spacing across `FileTreeView`, `OpenEditors`, `SearchPanelView`, `GitPanelView`, `WorkflowsPanel`; legacy `--c-*` diff pills. | Clean `36px` machined header band separated by `--grid-minor`, explicit `1px` tree indent guide rails, `28px` keyboard-instant (`0ms`) rows with crisp active marker bar. `GitPanelView` displays recessed commit message textarea (`--elev-well`), hardware `Stage All / Commit` tactile keys, and semantic `--ok`/`--info`/`--err` status badges without `--c-*`. `WorkflowsPanel` cards framed as tactile `--ink-mid` modules with `--elev-card`. | Exact explorer context menu (`ExplorerContextMenu`), pending edit file badges (`FileTreeView.pending.test.tsx`), `OpenEditors` unsaved count, live git/workflow state. |
| **`EditorTabBar` & `EditorRegion` & CodeMirror** (`components/editor/*`, `layout/EditorRegion.tsx`, `features/editor/cm-theme.ts`, `styles/editor.css`) | Inactive vs active tabs look low-contrast in dark/daylight; line hover uses undefined/raw alpha; breadcrumbs look plain. | **TabWell & Seamless Tab Cap:** `EditorTabBar` sits on recessed `--ink-well` track (`36px`). Active tab steps *up* (`--ink-canvas`, `--bevel-top`, `margin-bottom: -1px`, left/right `--grid-major` seams) melting seamlessly into the reading pane! Breadcrumbs form a tight `28px` hairline strip (`--grid-minor`). CodeMirror container gets subtle `1px` recessed framing (`--bevel-inset` on outer `.editor-canvas-frame`, zero blur inside `.cm-content`!), crisp `tabular-nums` gutter numbers separated by `--grid-minor`, and high-contrast monochrome `--syn-*` syntax palette. | Keeps preview vs pinned tabs, dirty dots, tab context menu, inline diagnostic popovers, interactive minimap, empty-state quick keys, dirty buffer protections. |
| **`BottomDock` (`Problems` · `Terminal` · `Decisions`)** (`layout/BottomDock.tsx`, `features/dock/*`, `styles/dock.css`, `terminal-theme.ts`) | Tab bar lacks physical distinction from panel body; Decisions split table shares flat background with terminal. | `36px` machined header with segmented dock tabs (`Problems`, `Terminal`, `Decisions`), each displaying `tabular-nums` count pill inside `--ink-well`. Resize handle gains subtle `24px × 2px` milled grip ridge centered on `--grid-intersect`. **Terminal** keeps exact `.terminal-body/.terminal-view/.terminal-xterm` flex rules (`min-width: 0; min-height: 0; overflow: hidden;` per `terminal-layout.test.ts`), synced ANSI themes across Dark/Galaxy/Daylight inside recessed `--ink-well`. **Problems** uses aligned `--grid-minor` diagnostic rows (`tabular-nums` `Ln:Col`). | Exact `BOTTOM_TABS` order `['problems', 'terminal', 'decisions']`, live process/diagnostic bindings. |
| **`StatusBar`** (`layout/StatusBar.tsx`, `styles/shell.css`) | Flat `22px` bar mixing interactive and passive items with identical styling. | `24px` precision instrument bar (`--ink-low`, top `--grid-major`). Left zone renders tactile status chips separated by `1px` `--grid-minor` hairlines: **`Workspace Trust`** (`Trusted` / `Restricted` clickable -> opens Settings Trust tab), **`Git Branch`**, **`Diagnostics` (`E`/`W` `tabular-nums`)**. Right zone renders **`Ln X, Col Y`**, **`Local-Only Lock`** (emerald shield lock pill -> opens Privacy settings), **`Permission Mode`**, and **`Keyring/Engine`**. Zero passive fluff; hover subtly highlights interactive plates. | Every indicator tied strictly to live state; zero fake metrics. |
| **`CommandPalette` & `OnboardingOverlay` & `CheatSheet`/`AboutDialog`** (`components/*`, `features/onboarding/*`, `styles/onboarding.css`, `cheatsheet.css`) | `CommandPalette` has flat overlay look; `<kbd>` keys are flat text chips; `OnboardingOverlay` mixes utility cards with old alphas. | `CommandPalette` becomes floating hardware drawer (`--surface-floating`, `1px solid --grid-major`, `--elev-floating`), recessed input (`--elev-well`), `0ms` active row indicator with solid `--border-focus` left rail, and molded mechanical `<kbd>` keycaps (`--elev-key`, monospace `tabular-nums`). `OnboardingOverlay` presents one crisp centered workstation card with clean hardware icon tile + 3 real workspace launch actions. | Exact keyboard shortcuts (`Ctrl+Shift+P` / `Ctrl+P` / `?` / `F1`), dismissible states. |

---

### C.2 Settings & Trust Experience (`SettingsDialog`, `SettingsPanelView`, `DecisionProvidersSection`, `ConnectModal`)

| Component / Files | Current UX & Visual Friction | Tactile & Architectural Redesign | Preserved Contracts |
|---|---|---|---|
| **`SettingsDialog` & `SettingsPanelView`** (`components/SettingsDialog.tsx`, `features/sidebar/SettingsPanelView.tsx`, `styles/cheatsheet.css`, `sidebar.css`) | **Biggest UX friction in the app:** `SettingsDialog` reuses `.cheatsheet` (`width: min(704px, 92vw)`), squeezing a full multi-section settings UI with 6 top nav tabs, narrow `136px–140px` inputs, and cramped wrapping inside provider cards. | Upgrade `.settings-modal` into a spacious **Desktop Workstation Settings Window (`width: min(920px, 92vw); height: min(680px, 86vh)`)** using `--surface-floating` + `--elev-floating`. Restructure `SettingsPanelView` internally with a **2-column Desktop Grid** (`200px` fixed vertical navigation rail on left separated by `--grid-major` seam; `1fr` spacious scrolling inspector canvas on right with max `640px` readable measure and crisp `--grid-minor` card groups). Inputs expand to proper `220px–280px` recessed wells (`--elev-well`); switches and profile radios become unmistakable tactile hardware toggles (`--elev-key`). | Keeps `SettingsDialog` strictly modal (never in sidebar), exact section tabs (`General`, `Appearance`, `Agent`, `Providers`, `Trust & Privacy`, `About`), all `data-testid` attributes and form labels intact for `SettingsPanelView.*.test.tsx`. |
| **Trust & `local_only` Privacy Cards** (`SettingsPanelView.tsx`: `workspace-trust-card`, `local-only-card`, `scoped-grants-card`) | Trust status, global vs per-workspace `local_only`, skipped rules, and grant risk ceilings sit as visually similar text paragraphs, taking > 5s to parse. | Add a unified **Top Trust Readout Strip** at top of the Trust section divided into 3 equal hairline-bordered tiles (`Workspace Trust`, `Effective Privacy Boundary`, `Scoped Grant Ceiling`). Toggle buttons sit in recessed toggle tracks (`--elev-well`). Untrusted skipped rule paths (`.skarn/rules`, workspace `AGENTS.md`) display inside an indented hairline list with explicit `Blocked / Untrusted` lock chips. **`scoped-grants-card`** becomes an aligned rule table (`Action`, `Scope`, `Risk`, `Revoke`) with an explicit `--warn`/`--err` notice explaining `High`/`Critical` ceiling locks (`Only AllowOnce / Deny allowed`). | `workspace-trust-card`, `local-only-card`, `effective-local-only-status`, `scoped-grants-card`, immediate orchestrator `SettingsPatchDto` propagation. |
| **`DecisionProvidersSection`** (`features/sidebar/DecisionProvidersSection.tsx`, `styles/sidebar.css`) | 4 complex cards (Laya lifecycle + Jev + Gemini Free-tier guard + Custom) + Priority Ordering stack awkwardly when narrow, making Gemini's fail-closed Free-tier rule or Laya hardware readiness easy to skim past. | Give each provider a structured **Hardware Module Plate** (`--ink-mid`, `--elev-card`, `1px solid --grid-major`) with standardized 3-band layout: **Band 1 Header** (Provider Name + Locality badge `Local` vs `Cloud` + Live Status pill `Ready | NotInstalled | Installing | Failed | Key Configured`); **Band 2 Config Grid** (`Laya` 2×2 `tabular-nums` hardware spec tiles + tactile profile chips; `Jev`/`Gemini`/`Custom` write-only masked recessed key well + `Save Key` / `Clear Key` / `Test Connection` keycaps); **Band 3 Warnings/Footnotes** (dedicated high-contrast amber guard box for Gemini Free Tier + mandatory acknowledgment checkbox; HTTPS/loopback indicator on Custom). **Routing Order** displays numbered (`01..04` `tabular-nums`) draggable/reorderable tracks that stamp a crisp **`Blocked by local-only privacy mode`** badge right across Cloud rows when `effective_local_only === true`. | Exact test ids (`decision-providers-section`, Laya buttons, Gemini Free-tier ack gate, `Blocked by local-only privacy mode`, write-only masked keys, `test` endpoints). |
| **`ConnectModal`** (`features/auth/ConnectModal.tsx`, `styles/connect-modal.css`) | Currently the **#1 source of legacy CSS debt (`119` `var(--c-*)` references!)**, mixed radii, and dark-only assumptions that break Galaxy/Daylight consistency. | Complete token rewrite onto `--ink-*`, `--grid-*`, `--elev-*`, and `--surface-*`. Use a crisp 2-pane pairing modal (`220px` provider selector list left + `1fr` credential/connection stage right separated by `--grid-major`), tactile keycaps for `Test & Save` / `Disconnect`, and recessed credential wells (`--elev-well`). | Zero changes to keyring storage flows, OAuth/API key flows, or `ConnectModal.*.test.tsx` contracts. |

---

### C.3 Agent Experience & Multi-Window Workspace (`AgentDock`, `ToolCard`, `DecisionInspectorPanel`, `AgentsWorkspaceShell`)

| Component / Files | Current UX & Visual Friction | Tactile & Architectural Redesign | Preserved Contracts |
|---|---|---|---|
| **`AgentConversationSurface` & `AgentHeader` & Empty State** (`features/agent/components/AgentConversationSurface.tsx`, `AgentSessionTabs.tsx`, `styles/agent.css`, `agent-welcome.css`) | `AgentHeader` crams Orb + title + session pill + Stop + Chat/Plan + Trace button + Pop-out button + `"Editor only" / "Split"` buttons into a 40px header, causing wrapping/clipping at 380–420px dock width. Plus **two separate empty states** exist (`AgentConversationSurface` `.agent-welcome` vs `AgentExecutionFeed` empty hero with `ThinkingOrb` + `PromptSuggestions`). | **Single Authoritative Welcome State:** Consolidate into `AgentExecutionFeed`'s empty stage displaying flat SVG `ThinkingOrb` (with `<feGaussianBlur>` removed, crisp concentric precision rings instead!), concise capability summary, and 3 tactile starter keycaps (`PromptSuggestions`). **Streamlined `AgentHeader`:** Top row (`36px`, bottom `--grid-minor`): `[Active Session Dropdown · Live Status]` left + `[Trace] [Pop-out] [Stop]` right. Remove redundant `"Editor only | Split"` buttons already handled by `TitleBar`'s global mode switcher (or keep compact icon toggle only if tests assert `AgentDock` header controls — **verify `AgentDock.test.tsx` before removal!**), freeing ~140px of breathing room. `AgentSessionTabs` uses clean recessed tab rail (`--ink-well`) with crisp `+` new session key. | `AgentConversationSurface.test.tsx`, `AgentSessionTabs.recovery.test.tsx`, `AgentDock.test.tsx` labels/controls, trace popover trigger. |
| **`AgentComposer`** (`features/agent/components/AgentComposer.tsx`, `styles/agent.css`) | Broken CSS tokens (`--ink-line`, `--ink-focus`, `--ink-high`) drop focus borders; mode chip, `"Rules in effect"`, attachments, model picker, and send key feel visually unanchored. | Architect as a **Machined Command Console**: Outer chassis card (`--ink-mid`, `--elev-card`, `1px solid --grid-major`), inner recessed textarea well (`--ink-well`, `--elev-well`), focusing cleanly with solid `1px`/`2px` `--border-focus`. **Two-tier instrument strip:** **Top strip (`--grid-minor` top rule):** `[Permission Mode Key + Shift+Tab <kbd>]` (distinct subtle ink cue per mode: neutral `Read-only`, outlined `Ask before changes`, blue-tinted `Auto-edit`, amber-warn `Full access`) + `[Rules in effect (N)]` interactive chip + `@` context attachments. **Bottom action row:** `[+ Attach] [Model Selector]` left, `[Primary Tactile Send / Stop]` right. | 4 canonical permission mode labels (`Read-only`, `Ask before changes`, `Auto-edit`, `Full access`), `Shift+Tab` cycle, `Rules in effect` popover/drawer, file drag-and-drop (`AgentComposer.drop.test.tsx`, `AgentComposer.s3.test.tsx`). |
| **`ToolCard` & Scoped Approvals** (`features/agent/components/ToolCard.tsx`, `styles/agent.css`) | Pending approval gate places **6 nearly identical buttons** (`Deny once`, `Always deny (session)`, `Always deny (project)`, `Always allow (session)`, `Always allow (project)`, `Allow once`) into a narrow dock column alongside redundant `Review` + `Needs Approval` pills — overwhelming first-time and power users alike. | **2-Second Scan Architecture:** **Header** (`32px`, bottom `--grid-minor`): `[Tool Icon + Monospace Name + Target File/Cmd]` left; `[Risk Badge (Low/Med/High/Crit)]` + `[Blocked Badge (`tool-blocked-badge`) when policy_blocked]` + `[Duration `tabular-nums`]` + `[Trace]` right (collapse redundant `Review` pill when `Needs Approval` is active!). **Body:** Crisp recessed code/diff/stdout well (`--ink-well`, `1px solid --grid-minor`). **Two-Tier Approval Deck:** **Tier 1 Primary Bar (`flex` row):** prominent primary tactile **`Allow once`** key and subtle tactile **`Deny once`** key (`1-to-3` clarity). **Tier 2 Compact Scope Bar (below `--grid-minor`):** cleanly grouped `Session` / `Workspace` persistent allow/deny micro-keys (`Allow (session)`, `Allow (project)`, `Deny (session)`, `Deny (project)`) — when `risk` is `High` or `Critical`, persistent Allow buttons show an unmistakable muted lock state + **`approval-risk-ceiling`** warning strip (`"High/Critical actions allow single-turn execution only"`). All exact button text labels remain present for keyboard users & `ToolCard.s3.test.tsx`! | Preserves all `ToolCard.s3.test.tsx` button labels, `tool-risk-badge`, `tool-blocked-badge`, `approval-risk-ceiling`, inline `DecisionTraceDrawer`, suppressed fake `exitCode: 1`. |
| **`AgentQuestionCard` & `AgentExecutionFeed` Undo Checkpoints** (`AgentQuestionCard.tsx`, `AgentExecutionFeed.tsx`) | Countdown timer lacks tabular alignment; turn checkpoint footer blends into message prose. | **`AgentQuestionCard`:** Raised card (`--elev-card`) with header strip containing live `tabular-nums` **5:00 countdown bezel (`question-countdown`)**, tactile `Pause` / `Resume` key, and crisp `Unanswered, auto-continued` (`question-timed-out-pill`) state badge on timeout; choices rendered as full-width tactile radio plates (`--surface-3` + `--elev-key`) with `1/2/3` keycaps. **`AgentExecutionFeed`:** Crisp `--grid-major` turn boundary footer (`turn-checkpoint-${turn_id}`) featuring files-touched `tabular-nums` tally + tactile `Undo turn` / `Reapply` button + high-clarity floating **`checkpoint-conflict-dialog`** (`--elev-floating`). | `AgentQuestionCard.s3.test.tsx`, `AgentExecutionFeed.undo.test.tsx`, `AgentExecutionFeed.scroll.test.tsx`. |
| **`DecisionTraceDrawer` & `BottomDock` `DecisionInspectorPanel`** (`DecisionTraceDrawer.tsx`, `features/dock/DecisionInspectorPanel.tsx`, `dock.css`) | Trace details list dense text fields sequentially with low visual hierarchy between routing, evidence trust tags, probabilities, and FSM path; A/B eval table numbers drift slightly without fixed tabular rules. | **Inspector Workstation Grid:** Left `280px` filterable trace feed (`Tier | Provider | Hop | Duration` pill rows) separated by `--grid-major` from Right structured detail deck grouped by crisp `--grid-minor` hairline grids: **1. Routing Strip** (`Selected Tier`, `Provider`, `Model`, `Hop Count <= 2`, `Local-Only Blocked` badge), **2. FSM Path Stepper** (`inspector-fsm-path` discrete connected nodes), **3. Probability Meter Table** (`tabular-nums` horizontal solid-fill meter bars inside recessed wells), **4. Tagged Evidence Table** (`VerifiedFact` neutral-emerald, `UntrustedWorkspace` amber caution chip, `Inferred` faint), **5. Telemetry & Isolated A/B Eval Sub-Tab** (`decision-eval-table`, `decision-telemetry-table` strictly `tabular-nums` aligned right for Confusion Matrix %, ECE, p50/p95 ms, Cost $, Tier-3 reduction %). | Exact `data-testid` hooks (`decision-inspector-panel`, `decision-trace-list`, `decision-trace-detail`, `inspector-fsm-path`, `decision-eval-panel`, `decision-eval-table`, `decision-telemetry-table`, `decision-trace-drawer`, `decision-trace-fsm`), zero leakage of secrets/raw source. |
| **`AgentPlanSpine` & `AgentsWorkspaceShell`** (`features/agent/components/AgentPlanSpine.tsx`, `features/agents-workspace/*`) | `AgentPlanSpine` mixes dead `.zcode-*` classes, inline styles, and `11` `--c-*` tokens; `agents-workspace.css` hardcodes dark-only `#hex`/`rgba` colors. | Refactor `AgentPlanSpine` onto `--ink-*`, `--grid-*`, `--elev-card`, and `--ok/--info/--warn` semantic tokens; purge inline styles and `.zcode-*` legacy names. Migrate all 4 files in `features/agents-workspace/*.css` onto core `tokens.css` variables so the standalone Agents window renders identically across **Dark**, **Galaxy**, and **Daylight** modes with crisp architectural grids and tactile rail keys. | Keeps `AgentsNavigationRail`, `AgentsContextPane`, `AgentsChangesView`, `AgentsAutomationsView`, `AgentsCustomizationsView`, and `AgentsWorkspaceShell.test.tsx` contracts 100% green. |

---

## D. 3-Card Execution Split (`R1` → `R2` → `R3`)

Every card lands as an atomic, clean commit where `tsc --noEmit`, existing + updated Vitest suites, and `node .agents/skills/skarn-craft-constitution/scripts/css-audit.mjs --strict` all pass at `exit 0`. **Legacy `--c-*` entries in `styles/palette.css` stay backward-compatible through `R1` and `R2` and are removed completely at the end of `R3` once every CSS/TSX reference reaches `0`**, ensuring zero unstyled states between commits.

### Card `R1` — Craft Constitution v2, Material Physics & Token Foundation
**Goal:** Lock CSS Constitution v2 tooling, deploy the 5-step Dark/Galaxy/Daylight surface ladder, architectural gridline tokens, closed `--elev-*` / `--bevel-*` physics, `tabular-nums` foundation, and fix broken `--ink-*` tokens without changing component structure yet.

| Owned Files (Exact Paths) | Changes |
|---|---|
| `.agents/skills/skarn-craft-constitution/SKILL.md`<br>`.agents/skills/skarn-craft-constitution/references/craft-rules.md`<br>`.agents/skills/skarn-craft-constitution/scripts/css-audit.mjs` | Upgrade to Constitution v2: enforce `--elev-*`/`--bevel-*` token firewall (`rawBoxShadow`), `--surface-*`/`--bevel-*` gradient firewall, and fail `--strict` on nonzero `bannedEffects` or `rawBoxShadow`. Emit `legacyCTokens` progress metric. |
| `apps/skarn-desktop/frontend/src/styles/tokens.css`<br>`apps/skarn-desktop/frontend/src/styles/palette.css`<br>`apps/skarn-desktop/frontend/src/styles/theme-galaxy.css` | Implement calibrated 5-step Dark / Daylight / Galaxy palettes (`#090a0d..`, `#dfe4ed..`, `#030208..`), `--grid-major`, `--grid-minor`, `--grid-intersect`, closed `--elev-*` + `--bevel-*` set (strictly zero `#ffffff`/`rgba(255,255,255)` in `theme-galaxy.css`), keep exact `--font-scale` assertions verbatim, preserve `--c-*` temporarily until `R3`. |
| `apps/skarn-desktop/frontend/src/styles/base.css`<br>`apps/skarn-desktop/frontend/src/styles/animations.css` | Add `.tabular-nums` utility rules, refine focus ring (`2px solid var(--border-focus)`), crisp scrollbars, and `--dur-press: 80ms` / `--dur-hover: 120ms` / `--dur-panel: 200ms` reduced-motion gates. |
| `apps/skarn-desktop/frontend/src/styles/agent.css` (targeted token hotfix lines `2885, 2890, 3361, 3394, 3405, 3532, 3533`) | Repair undefined `--ink-line` -> `--grid-minor`, `--ink-focus` -> `--border-focus`, `--ink-high` -> `--grid-major`. |
| `apps/skarn-desktop/frontend/src/features/theme/galaxy.test.ts`<br>`apps/skarn-desktop/frontend/src/styles/font-scale.test.ts`<br>`apps/skarn-desktop/frontend/src/features/theme/theme.test.ts` | Expand `galaxy.test.ts` to assert contrast/presence of `--grid-major`, `--grid-minor`, `--bevel-top`, `--bevel-inset`, and all `--elev-*` tokens + add matching Light/Daylight contrast suite parity. |

**`R1` Exit Gate:** `tsc --noEmit` exits `0`; `galaxy.test.ts`, `font-scale.test.ts`, `theme.test.ts` pass; `css-audit.mjs --strict` exits `0`.

---

### Card `R2` — Workbench Shell, Editor Chrome, Settings Workstation, ConnectModal & Process Docks
**Goal:** Transform the outer IDE frame (`TitleBar`, `ActivityBar`, `PrimarySidebar`, `EditorTabBar`, `EditorRegion` + CodeMirror chrome, `BottomDock` + `Problems` / `Terminal` / `Decisions`, `StatusBar`, `CommandPalette`, `OnboardingOverlay`, `SettingsDialog`/`SettingsPanelView`/`DecisionProvidersSection`, `ConnectModal`) into tactile machined aluminum / obsidian hardware, migrating all their `--c-*` references onto semantic tokens.

| Owned Files (Exact Paths) | Changes |
|---|---|
| `apps/skarn-desktop/frontend/src/styles/shell.css`<br>`apps/skarn-desktop/frontend/src/styles/editor.css`<br>`apps/skarn-desktop/frontend/src/styles/dock.css`<br>`apps/skarn-desktop/frontend/src/styles/sidebar.css`<br>`apps/skarn-desktop/frontend/src/styles/connect-modal.css`<br>`apps/skarn-desktop/frontend/src/styles/onboarding.css`<br>`apps/skarn-desktop/frontend/src/styles/cheatsheet.css` | Apply gridline seams, recessed well/keycap elevations, tactile `:active` depression, seamless active editor tab cap, `tabular-nums` alignment, two-pane `920×680` Settings Workstation sizing, and purge **every** `var(--c-*)` reference across `connect-modal.css` (`119`), `sidebar.css` (`18`), `editor.css` (`14`), `dock.css` (`6`), plus co-located `explorer-dialog.css`, `open-editors.css`, `workflows.css`. Keep `.terminal-body/.terminal-view/.terminal-xterm` exact constraints intact. |
| `apps/skarn-desktop/frontend/src/layout/{TitleBar,ActivityBar,PrimarySidebar,EditorRegion,BottomDock,StatusBar,ShellGrid}.tsx` | Refine 3-zone `TitleBar`, grouped `ActivityBar` keys, `BottomDock` count pills & resize grip tick (`--grid-intersect`), and crisp `StatusBar` interactive hardware plates. Preserve all `shell-truth-routing.test.tsx` contracts. |
| `apps/skarn-desktop/frontend/src/components/{CommandPalette,SettingsDialog,AboutDialog,CheatSheet,NotificationCenter,ToastViewport,UpdatePrompt}.tsx`<br>`apps/skarn-desktop/frontend/src/components/editor/{EditorTabBar,EditorBreadcrumbs,EditorMinimap,CodeCanvas}.tsx` | Mechanical `<kbd>` keycaps, floating elevation containers, crisp tab well + seamless active tab bridge, inline diagnostic bands, interactive minimap bezel. |
| `apps/skarn-desktop/frontend/src/features/editor/cm-theme.ts`<br>`apps/skarn-desktop/frontend/src/features/dock/{DecisionInspectorPanel,ProblemsPanel,TerminalPanel}.tsx`<br>`apps/skarn-desktop/frontend/src/features/dock/terminal-theme.ts` | Align CodeMirror gutter/active line/selection & xterm ANSI themes with the new 5-step surface ladder; upgrade `DecisionInspectorPanel` master-detail grid + `tabular-nums` A/B Eval table. |
| `apps/skarn-desktop/frontend/src/features/sidebar/{SettingsPanelView,DecisionProvidersSection,FileTreeView,GitPanelView,SearchPanelView,OpenEditors}.tsx`<br>`apps/skarn-desktop/frontend/src/features/sidebar/{explorer-dialog.css,open-editors.css}`<br>`apps/skarn-desktop/frontend/src/features/workflows/{WorkflowsPanel.tsx,workflows.css}`<br>`apps/skarn-desktop/frontend/src/features/auth/ConnectModal.tsx`<br>`apps/skarn-desktop/frontend/src/features/onboarding/OnboardingOverlay.tsx` | 2-column Settings Workstation layout, top Trust/Privacy readout strip, hardware provider plates (`Laya`, `Jev`, `Gemini` Free-tier warn box, `Custom`, `local_only` cloud lock badge), 2-column `ConnectModal`, tactile `WorkflowsPanel` cards & `OnboardingOverlay`. |

**`R2` Exit Gate:** `tsc --noEmit` exits `0`; all shell/sidebar/dock/editor/settings/auth Vitest files pass; `css-audit.mjs --strict` exits `0`.

---

### Card `R3` — Agent Conversation, Scoped Approvals, Plan Spine, Multi-Window Workspace & Final `--c-*` Purge
**Goal:** Complete the tactile redesign across the Agent dock and multi-window Agents workspace, refactor `AgentPlanSpine` & SVG presence components (`ThinkingOrb`, `BotAvatar`), remove all remaining hardcoded `#hex`/`rgba()` values and `--c-*` references, and delete the legacy `--c-*` block from `palette.css`.

| Owned Files (Exact Paths) | Changes |
|---|---|
| `apps/skarn-desktop/frontend/src/styles/agent.css`<br>`apps/skarn-desktop/frontend/src/features/agent/components/{agent-attachments,agent-welcome,subagent-pets,subagent-results,subagent-session-view}.css` | Full machined tactile styling for Agent Header, Session Tabs, Composer command well, ToolCards, Two-Tier Approval deck, QuestionCard countdown, Turn checkpoints, Trace drawer, Subagent results/pets; eliminate all `6+` remaining `--c-*` refs. |
| `apps/skarn-desktop/frontend/src/features/agent/components/{AgentConversationSurface,AgentSessionTabs,AgentComposer,AgentExecutionFeed,ToolCard,AgentQuestionCard,DecisionTraceDrawer,AgentPlanSpine,AgentPlanCard,AgentTodoSpine,PlanCard,PromptSuggestions,ReasoningAccordion,TurnReportCard,WorkflowCard,CodeBlock,MarkdownMessage,SubagentPets,SubagentResults,SubagentSessionView}.tsx` | Deduplicate empty welcome stage, streamline `AgentHeader`, clarify 2-tier `ToolCard` approval hierarchy + `High`/`Critical` ceiling indicator + `Blocked` badge, add `tabular-nums` timers/stats, clean `AgentPlanSpine.tsx` (`11` `--c-*` + `.zcode-*` removed). |
| `apps/skarn-desktop/frontend/src/features/agent/presence/{ThinkingOrb,BotAvatar,BorderBeam,VoiceBeam,LiquidPill}.tsx` | Remove `<feGaussianBlur>` SVG filter from `ThinkingOrb.tsx`, replace `7` `--c-*` SVG fills in `ThinkingOrb` + `BotAvatar` with semantic tokens (`--fg-default`, `--ink-well`, `--grid-major`), crisp reduced-motion compliance. |
| `apps/skarn-desktop/frontend/src/features/agents-workspace/{AgentsWorkspaceShell,AgentsNavigationRail,AgentsWorkspaceHeader,AgentsContextPane,AgentsChangesView,AgentsCustomizationsView,AgentsAutomationsView,AgentsFilePreview}.tsx`<br>`apps/skarn-desktop/frontend/src/features/agents-workspace/{agents-workspace,agents-navigation-rail,agents-context,agents-customizations}.css` | Replace every hardcoded `#hex`/`rgba(...)` value in `agents-workspace.css` with core tokens (`--ok`, `--err`, `--warn`, `--info`, `--tint-*`, `--grid-*`, `--elev-*`) so Dark, Galaxy, and Daylight all render cleanly across multi-window boundaries. |
| `apps/skarn-desktop/frontend/src/styles/palette.css` | Delete obsolete ~240-line `--c-*` compatibility block after asserting `rg "var\(--c-" apps/skarn-desktop/frontend/src` returns `0` matches. Optionally enable zero-legacy check in `css-audit.mjs --strict`. |

**`R3` Exit Gate:** `rg "var\(--c-" apps/skarn-desktop/frontend/src/` returns `0`; `tsc --noEmit` exits `0`; full `vitest run` (`64` test files) passes; `node .agents/skills/skarn-craft-constitution/scripts/css-audit.mjs --strict` exits `0`.
