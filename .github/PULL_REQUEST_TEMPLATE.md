## What

<!-- Brief summary of the change and why it is needed. -->

## Scope

<!-- Which area(s) does this touch: apps/skarn-gpui, skarn-runtime, skarn-ai,
     skarn-decision, skarn-git, skarn-lsp, skarn-workflow, assets/brand, installer, CI? -->

## Verification

<!-- See CONTRIBUTING.md. Include commands and results. Skip Cargo for documentation-only changes. -->

- [ ] Checked the diff, affected links and applicable repository checks
- [ ] For Rust changes, ran targeted tests and linted the affected crates
- [ ] Reviewed platform-specific behavior where applicable

## Invariants

- [ ] Colors, fonts, radii, and motion follow Studio v3 Craft tokens (`apps/skarn-gpui/src/theme.rs`, `reduce_motion` respected)
- [ ] Any background Windows child process sets `CREATE_NO_WINDOW` (no console flash)
- [ ] No secrets, tokens, or `.env` files committed

## Notes for the reviewer

<!-- Risks, screenshots (Basalt Dark / Alabaster Daylight if UI changed), and intentional non-goals. -->
