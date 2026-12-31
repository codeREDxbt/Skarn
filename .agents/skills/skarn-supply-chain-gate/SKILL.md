---
name: skarn-supply-chain-gate
description: Check update provenance, release assets, provider onboarding and licensing when changing Skarn's Rust updater, GPUI setup, installer or release workflows.
---

# Skarn supply-chain gate

## Updates and releases

- Set the repository once in `[workspace.package]` in the root `Cargo.toml`. Inherit it in member crates and read `CARGO_PKG_REPOSITORY` in Rust.
- Restrict update offers to that repository. Keep a regression fixture proving a legacy repository release tagged `9.9.9` produces no offer.
- Match `Skarn-Setup-<tag>.exe` and its `.sha256` sidecar. Change installer output and updater matching together.
- Verify the checksum before installation. A checksum from the same release checks integrity only and cannot authenticate the publisher.

## Bring your own key (BYOK)

- Show four neutral cards on first run. Offer Anthropic, OpenAI, Local/Ollama and Custom endpoint without preselection or recommendation badges.
- Keep legacy gateway presets, key hints and routing heuristics out of onboarding. Label OpenRouter as an aggregator.

## License and verification

Preserve the original MIT copyright and permission notice in `LICENSE` when adding attribution. Keep Git history intact.

Run the strict legacy reference check after changes.

```sh
node .agents/skills/skarn-supply-chain-gate/scripts/check-legacy-refs.mjs --strict
```
