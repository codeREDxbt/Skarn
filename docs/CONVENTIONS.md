# Engineering conventions

## Production file size

Use `default_max_prod_loc = 800` for new Rust files. Exclude `#[cfg(test)]` code and `**/tests/**` from `prod_loc`. Apply the Phase 3 split threshold of 1,500 production lines to large files. Extract cohesive responsibilities and keep tests close to the behavior they exercise.

Review counts manually in Phase 1. Planned enforcement pairs `scripts/check-file-sizes.mjs` with `scripts/file-size-ratchet.json` to track oversized files and prevent growth. Neither file ships in this phase.

## GPUI identifiers and copy

Keep element IDs stable across copy changes. Use `overview-*` for overview controls, `execution-plane-*` for plane selection, `model-picker-*` for model selection and `swarm-*` for swarm controls.

Use “Coding Plane” or “Execution Plane” consistently within a surface. Retire “Plane & Provider” when touching old copy. Keep provider selection distinct from execution mode.

## Rust review

- Justify each new Cargo dependency in the PR. Explain why existing crates fall short and assess platform support and build cost.
- Scope `#[allow(...)]` to the smallest item and explain why it is necessary. Remove unused code before considering `dead_code`. Group related inputs before suppressing `clippy::too_many_arguments`.
- Keep Windows and Linux behavior equivalent. Gate OS-specific imports and implementations together. Use temporary directories, make Unix fixtures executable before spawning and cover both platform paths in CI.
- Follow the [root verification ladder](../AGENTS.md) for the affected crate.
