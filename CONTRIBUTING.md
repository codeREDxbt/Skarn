# Contributing to Skarn

Thanks for contributing to Skarn. Contributions should stay lean, native pure-Rust, and aligned with Studio v3 Craft.

## Branch & PR Workflow

1. Branch from `main` using a short descriptive prefix (`feat/...`, `fix/...`, `chore/...`, `docs/...`, `refactor/...`).
2. Keep pull requests focused on one logical change. Do not mix unrelated formatting or doc edits.
3. Fill out the PR template (`.github/PULL_REQUEST_TEMPLATE.md`) and run all local gates before requesting review.

## Commit Style

Use [Conventional Commits](https://www.conventionalcommits.org/):

```text
feat(gpui): add cleavage shear monolith indicator
fix(runtime): suppress child process console flash
chore(brand): update split hexagonal mineral monolith assets
docs(readme): refresh installation and roadmap guide
```

## Local Verification Gates (`-j 2` low-RAM)

Run these before pushing (the `-j 2` limit keeps memory pressure predictable on Windows dev machines):

```powershell
cargo deny check
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --target-dir target -j 2 -- -D warnings
cargo test -p skarn-gpui --locked --target-dir target -j 2
node .agents/skills/skarn-decision-invariants/scripts/check-decision-hygiene.mjs
node .agents/skills/skarn-supply-chain-gate/scripts/check-legacy-refs.mjs --strict
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\check-release-metadata.ps1 -RequireChangelog
```

## Engineering & Visual Invariants

- **Zero unnecessary runtime dependencies:** Prefer existing workspace crates and pure-GPUI primitives over adding new Cargo dependencies.
- **Windows `CREATE_NO_WINDOW`:** Every background child process spawned on Windows (`std::process::Command` / `tokio::process::Command`) must apply `CREATE_NO_WINDOW` (`0x0800_0000`) so it never flashes a console window.
- **Studio v3 Craft:** Pull colors, radii, spacing, and typography exclusively from `apps/skarn-gpui/src/theme.rs` (`BasaltDark`, `AlabasterDaylight`, `CordieriteGalaxy`). Use matte surfaces, `1px` architectural hairlines, `tabular_nums()` for telemetry, and respect `App::reduce_motion` for any animation.
- **Brand & provider assets:** Update vector sources under `assets/brand/` and regenerate rasters/icons with `python assets/icons/generate_icons.py` rather than hand-editing `.ico` or `.bmp` files. Third-party provider logos under `apps/skarn-gpui/assets/brands/` are attributed in `THIRD_PARTY_NOTICES.md`.
- **Credentials & privacy:** Never commit API keys, tokens, `.env` files, or `.pfx`/`.pem`/`.key` signing material.
