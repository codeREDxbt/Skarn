# Skarn Craft & Tactile Workstation Reference (v2)

## Visual Language: Precision Hardware Machined Instrument
- **5-Step Surface Ladder (Dark / Galaxy / Daylight):**
  - Step 0: `--ink-well` (recessed wells, inputs, composer trough, terminal floor)
  - Step 1: `--ink-canvas` (editor reading plane, active seamless tab cap)
  - Step 2: `--ink-low` (anodized chassis: TitleBar, ActivityBar, PrimarySidebar, BottomDock, AgentDock, StatusBar)
  - Step 3: `--ink-mid` (raised cards: ToolCard, Settings cards, Composer outer deck)
  - Step 4: `--surface-3` (tactile keycaps, chips, segmented thumbs)
  - Step 5: `--surface-floating` (CommandPalette, SettingsDialog, ConnectModal, trace popovers)
- **Architectural Gridlines:** `--grid-major` (`--ink-hi` alias), `--grid-minor` (`--ink-rule` alias), `--grid-intersect`. Assign single-sided seams per owning shell cell to avoid `2px` doubling at 125%/150% Windows DPI.
- **Concentric Radius Tiers (T3 Option B):** `RADIUS_0 = 0px`, `RADIUS_1 = 2px` (keycaps, tight micro-badges), `RADIUS_2 = 4px` (inner segments, chips), `RADIUS_SM = 6px` (buttons, rows, callouts, inputs), `RADIUS_MD = 10px` (popovers, cards, bubbles), `RADIUS_LG = 14px` (modals), `RADIUS_PILL = 999px` (status dots, circular gauges). Zero raw numeric `rounded(px(...))` bypasses.

## Status Bar Policy: Live or Absent
- Every displayed item must react to real state changes.
- Zero fake spinners, hardcoded cursor coordinates, hardcoded encoding/language fallbacks, or decorative unclickable chips.

## One Home Per Concept
| Concept | Single Surviving Home | Delete / Avoid Duplicates |
|---|---|---|
| Provider + API key + Decision BYOK | `Settings -> Trust & Providers` + `ConnectModal` | Duplicate sidebar settings routes |
| Model & Reasoning effort | Composer | Separate duplicate global pickers |
| Project instructions | `AGENTS.md` + `.skarn/rules` + `Rules in effect` popover | Hidden precedence rules |
| New work | `AgentSessionTabs` new button / Command Palette | Duplicate `+` rail clutter |
| Blocking file errors | Tab indicator + Problems + status area | Auto-dismissing error-only toasts |

## Elevation & Motion Gate
- **Closed elevation tokens only:** `--bevel-top`, `--bevel-inset`, `--elev-well`, `--elev-key`, `--elev-key-hover`, `--elev-key-active`, `--elev-card`, `--elev-floating`.
- **Shadow blur ceiling:** `<= 6px` on inline controls/cards; `<= 24px` paired with `1px solid var(--grid-major)` on non-scrolling floating modals. Zero `box-shadow` on virtualized/scrolling rows.
- **Triggered 100+/day or keyboard-initiated:** `0 ms` (instant).
- **Tactile press (`:active`):** `80 ms` (`--dur-press`), `translateY(1px)` on raised buttons/pills only.
- **Hover feedback:** `120 ms` (`--dur-hover`), explicit `color`, `background-color`, `border-color`, `box-shadow`.
- **Disclosure / modal motion:** `200 ms` (`--dur-panel`, max `300 ms`), `--ease-out: cubic-bezier(0.22, 1, 0.36, 1)`, zero `ease-in`.

## `--strict` Audit Gate
`node .agents/skills/skarn-craft-constitution/scripts/css-audit.mjs --strict` fails (`exit 1`) on any nonzero count of:
- `*-polish.css` files
- `transition: all`
- `--glow-*` / `--glass-*` / `--grad-*` / `backdrop-filter` / unapproved gradients
- Raw `px` `border-radius` bypasses
- Raw literal `box-shadow` declarations outside `--elev-*` / `--bevel-*` definitions in `tokens.css`, `palette.css`, `theme-galaxy.css`
- With `--strict-no-legacy-c`: any remaining `var(--c-*)` reference.
