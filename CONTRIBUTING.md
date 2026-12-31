# Contributing to Skarn

Skarn is a native Rust application. See the [source map](docs/README.md#building-skarn) to locate the crate responsible for a change.

## Run from source

Install Git and stable Rust with rustup. The [toolchain file](rust-toolchain.toml) requests rustfmt and Clippy. Use Node.js and PowerShell 7 for repository checks.

- **Windows x64** — Install the MSVC C++ build tools and Windows SDK. Inno Setup is only needed to package the installer.
- **Linux x86_64** — Use a Wayland or X11 desktop with Vulkan. On Debian or Ubuntu, install the development libraries used by [Linux CI](.github/workflows/ci.yml).

```bash
sudo apt update
sudo apt install build-essential pkg-config libdbus-1-dev libfontconfig1-dev \
  libfreetype6-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev \
  libxcb1-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libvulkan1
```

From the repository root, launch both windows with `cargo run --locked -p skarn-gpui -- --both`.

## Branch & PR Workflow

1. Branch from `main` using a short descriptive prefix (`feat/...`, `fix/...`, `chore/...`, `docs/...`, `refactor/...`).
2. Keep pull requests focused on one logical change. Do not mix unrelated formatting or doc edits.
3. Fill out the PR template (`.github/PULL_REQUEST_TEMPLATE.md`) and run the applicable checks before requesting review.

## Commit Style

Use [Conventional Commits](https://www.conventionalcommits.org/):

```text
feat(gpui): add cleavage shear monolith indicator
fix(runtime): suppress child process console flash
chore(brand): update split hexagonal mineral monolith assets
docs(readme): refresh installation and session guides
```

## Local verification

For documentation-only changes, check links and run these fast checks from the repository root. Skip Cargo.

```powershell
git diff --check
node .agents/skills/skarn-decision-invariants/scripts/check-decision-hygiene.mjs
node .agents/skills/skarn-supply-chain-gate/scripts/check-legacy-refs.mjs --strict
pwsh -NoProfile -File scripts/check-release-metadata.ps1 -RequireChangelog
```

For Rust changes, use one verifier and keep the same Cargo target directory and flags. Check the affected crate during development, then lint it and run only the relevant tests. For example, when working on the composer, run these commands sequentially.

```sh
cargo check -p skarn-gpui --bin skarn-gpui
cargo clippy -p skarn-gpui --bin skarn-gpui --no-deps --locked -- -D warnings
cargo test -p skarn-gpui --bin skarn-gpui composer:: --locked
```

For library tests, use `--lib` and the affected module filter. Before pushing Rust changes, check the diff for private data and review platform-specific paths, executable permissions and imports. Run `cargo fmt --all -- --check` and one final `cargo clippy -p skarn-gpui --all-targets --no-deps --locked -- -D warnings`, substituting the touched crates. Leave full workspace suites to CI.

## Engineering & Visual Invariants

- **Zero unnecessary runtime dependencies:** Prefer existing workspace crates and pure-GPUI primitives over adding new Cargo dependencies.
- **Windows `CREATE_NO_WINDOW`:** Every background child process spawned on Windows (`std::process::Command` / `tokio::process::Command`) must apply `CREATE_NO_WINDOW` (`0x0800_0000`) so it never flashes a console window.
- **Studio v3 Craft:** Pull colors, radii, spacing, and typography exclusively from `apps/skarn-gpui/src/theme.rs` (`BasaltDark`, `AlabasterDaylight`, `CordieriteGalaxy`). Use matte surfaces, `1px` architectural hairlines, `tabular_nums()` for telemetry, and respect `App::reduce_motion` for any animation.
- **Brand & provider assets:** Update vector sources under `assets/brand/` and regenerate rasters/icons with `python assets/icons/generate_icons.py` rather than hand-editing `.ico` or `.bmp` files. Third-party provider logos under `apps/skarn-gpui/assets/brands/` are attributed in `THIRD_PARTY_NOTICES.md`.
- **Credentials & privacy:** Never commit API keys, tokens, `.env` files, or `.pfx`/`.pem`/`.key` signing material.
