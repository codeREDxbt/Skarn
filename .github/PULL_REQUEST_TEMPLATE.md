## What

<!-- Brief summary of the change and why it is needed. -->

## Scope

<!-- Which area(s) does this touch: apps/skarn-gpui, skarn-runtime, skarn-ai,
     skarn-decision, skarn-git, skarn-lsp, skarn-workflow, assets/brand, installer, CI? -->

## Verification Gates

- [ ] `cargo deny check`
- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets --locked --target-dir target -j 2 -- -D warnings`
- [ ] `cargo test -p skarn-gpui --locked --target-dir target -j 2`
- [ ] `node .agents/skills/skarn-decision-invariants/scripts/check-decision-hygiene.mjs` & `node .agents/skills/skarn-supply-chain-gate/scripts/check-legacy-refs.mjs --strict`

## Invariants

- [ ] Colors, fonts, radii, and motion follow Studio v3 Craft tokens (`apps/skarn-gpui/src/theme.rs`, `reduce_motion` respected)
- [ ] Any background Windows child process sets `CREATE_NO_WINDOW` (no console flash)
- [ ] No secrets, tokens, or `.env` files committed

## Notes for the reviewer

<!-- Risks, screenshots (Basalt Dark / Alabaster Daylight if UI changed), and intentional non-goals. -->
