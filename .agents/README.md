# Repository automation

For the native Rust desktop application, start with [Contributing](../CONTRIBUTING.md) and the [source map](../docs/README.md#building-skarn).

## Checks used by CI

The [CI workflow](../.github/workflows/ci.yml) runs decision hygiene, the strict legacy reference scan and release metadata checks. See [local verification](../CONTRIBUTING.md#local-verification) for commands.

## Skills and hooks

- [Operating workflow](WORKFLOW.md) defines Markdown Polis roles, quota-fallback routing, and the line-anchored Patch Manifest schema.
- [Agentic lessons](lessons.md) tracks Judge-gated Rust/GPUI pitfalls synced with `docs/LESSONS.md`.
- [Decision invariants](skills/skarn-decision-invariants/SKILL.md) cover snapshots, policy enforcement and provider boundaries.
- [Supply chain](skills/skarn-supply-chain-gate/SKILL.md) covers release and dependency checks.
- [Bounded verify loop](skills/skarn-verify-loop/SKILL.md) sets a retry limit and explains when to record a lesson.
- [Craft guidelines](skills/skarn-craft-constitution/SKILL.md) include historical web UI rules. For GPUI controls, check the [native reference](../docs/SKARN_REDESIGN_SPEC.md) and [theme source](../apps/skarn-gpui/src/theme.rs).

The optional [hooks](hooks/) are separate from GitHub Actions. Inspect the commands and paths in [hooks.json](hooks.json) before enabling them. The [path setup script](hooks/setup-abs-paths.mjs) rewrites paths for a local checkout. Keep machine-specific changes out of commits.
