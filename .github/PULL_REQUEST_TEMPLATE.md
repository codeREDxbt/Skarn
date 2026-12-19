## What

<!-- What does this PR do? One paragraph. -->

## Scope

<!-- Which area does this touch: editor, workspace, terminal, git, LSP, AI,
     workflows, decisions, installer, GPUI UI? -->

## Gate

- [ ] `cargo deny check`
- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets --locked -- -D warnings`
- [ ] `cargo test --workspace --locked`

## Design

- [ ] Colors, fonts, spacing, and radii come from the Studio v3 design tokens in
      `apps/skarn-gpui/src/theme.rs` (no hardcoded visual values)
- [ ] No secrets in files or logs (the API key lives in the OS keyring only)

## Notes for the reviewer

<!-- Risks, follow-ups, and anything intentionally left out of scope. -->
