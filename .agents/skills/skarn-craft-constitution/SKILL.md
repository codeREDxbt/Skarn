---
name: skarn-craft-constitution
description: Enforce Skarn's visual craft constitution (v2), region ownership routing rules, elevation/gradient firewalls, and CSS token discipline whenever editing CSS, tokens.css, layout shell TSX, status bar, or agent UI components.
---

# Skarn Craft Constitution (v2)

Load `references/craft-rules.md` before modifying CSS, `tokens.css`, or shell layout components.

## Non-Negotiable Rules

1. **Deletion before design (Live or Absent):** Remove lies and duplicate homes first (fake Git sync, hardcoded `Ln 1, Col 1`, `UTF-8`, `TypeScript` fallback, `core <hash>`, decorative unclickable controls).
2. **Region owns content kind:**
   - Left rail + sidebar = Project (`files`, `search`, `git`, `workflows`). A rail icon NEVER opens the bottom dock or hosts Settings.
   - Bottom dock = Process (`problems`, `terminal`, `decisions`).
   - Right dock = Task (`agent`).
   - Settings = Dedicated workstation modal (`SettingsDialog` / `SettingsPanelView`), never a 300px sidebar route.
3. **One vocabulary:** Permission modes are strictly `Read-only`, `Ask before changes`, `Auto-edit`, `Full access`.
4. **Tokens & Tactile Material Discipline (Constitution v2):**
   - Keep concentric radius tiers (`RADIUS_0 = 0`, `RADIUS_1 = 2`, `RADIUS_2 = 4`, `RADIUS_SM = 6`, `RADIUS_MD = 10`, `RADIUS_LG = 14`, `RADIUS_PILL` — amended Option B; zero raw `px` bypasses).
   - **Elevation Token Firewall (`box-shadow`):** Feature and shell stylesheets must NEVER declare literal `box-shadow` coordinates/alphas. Only `box-shadow: var(--elev-*)`, `box-shadow: var(--bevel-*)`, or `box-shadow: none` are legal. Concrete shadow values live exclusively in `--elev-*` and `--bevel-*` tokens inside `styles/tokens.css`, `styles/palette.css` (`[data-theme="light"]`), and `styles/theme-galaxy.css` (`[data-theme="galaxy"]`).
   - **Zero Scroll-Row Shadows:** Virtualized or high-frequency scrolling rows (`.cm-line`, `.file-tree-row`, `.problem-row`, `.decision-trace-list-item`, xterm cells) use flat token fills + `--grid-minor` 1px borders—never `box-shadow`.
   - **Surface Gradient & Effect Guard:** `--glow-*`, `--glass-*`, `--grad-*`, and `backdrop-filter` are unconditionally banned everywhere. `linear-gradient` and `radial-gradient` are banned outside approved `--surface-*` / `--bevel-*` token declarations in token sheets.
   - **Zero** `transition: all` — animate explicit properties only (`opacity`, `transform`, `color`, `background-color`, `border-color`, `box-shadow`).
   - **Zero** `*-polish.css` files and **zero** legacy `--c-*` tokens once R3 purge completes.
   - **Motion hierarchy:** Keyboard-initiated navigation & switching = `0ms`; tactile press (`translateY(1px)`) = `80ms` (`--dur-press`); hover color/border = `120ms` (`--dur-hover`); modal/drawer disclosure <= `200ms` (`--dur-panel`, max `300ms`); protect `prefers-reduced-motion` and `[data-reduced-motion="true"]`.
   - **Tabular numerals:** Numeric telemetry (`Ln:Col`, countdowns, latencies, `$` costs, diff counts, A/B eval tables) must apply `.tabular-nums` (`font-variant-numeric: tabular-nums; font-feature-settings: "tnum" 1;`).
   - No new CSS/UI frameworks (no Tailwind, shadcn, Lucide, or Motion runtime).
5. **Nine-state completeness:** Any modified core control must define: `default`, `hover`, `active`, `focus-visible`, `selected`, `disabled`, `loading`, `empty`, `error`.

## Mandatory Verification

Run after any CSS or shell layout edit:
```bash
node .agents/skills/skarn-craft-constitution/scripts/css-audit.mjs --strict
```
