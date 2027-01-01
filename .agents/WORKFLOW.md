# Markdown Polis Operating Workflow

This document is the operating constitution for multi-agent work in Skarn Studio. It pairs with root [AGENTS.md](../AGENTS.md), the Judge-gated pitfall index in [lessons.md](lessons.md), and the [bounded verify loop](skills/skarn-verify-loop/SKILL.md).

## 1. Capability Roles

- **Human Owner:** Makes product and architectural decisions, approves Figma/Figcraft designs, and owns merge and production risk.
- **Read-Only Principal Architect & Judge (Gemini):** Operates read-only unless explicitly granted `EDIT AUTHORIZED: <exact paths>`. Designs plans, critiques PRs and logs, issues Patch Manifests, and gates promotions into `.agents/lessons.md`.
- **Write-Enabled Executors:** Interchangeable models (`Astra`, `Sol`, `Helium`, or future models) that implement scoped tasks inside isolated Git worktrees and report raw verification evidence.

## 2. Judge-Gated Finding Exchange

- Executors report anomalies, unexpected diagnostics, and recurring failures with exact file paths, line numbers, and raw command logs.
- Executors **do not** unilaterally promote heuristics into `.agents/lessons.md`.
- The Judge decides whether a verified, recurring finding graduates to `.agents/lessons.md` as `ACTIVE` or is marked `RETRACTED` if superseded or disproven.

## 3. Git Isolation & Small PR Contract

- **1 branch = 1 worktree = 1 atomic task.** Never mix unrelated changes in one branch or reuse a dirty worktree.
- Separate **Phase 3A mechanical splits** (pure file/module extraction with zero behavior change) strictly from **Phase 3B audits/debloating** (dead-code removal, visibility narrowing, behavior-preserving cleanup).
- Follow the **Swarm Single-Verifier Rule** in root [AGENTS.md](../AGENTS.md): parallel writers never invoke Cargo concurrently; one designated verifier runs batched checks after all writers finish.
- **HARD STOP after `gh pr create`:** Never poll `gh pr checks --watch` or auto-merge after opening a PR.

## 4. Quota-Fallback Routing (`Astra` / `Sol` -> `Helium`)

| Task Class | Primary | Fallback |
| --- | --- | --- |
| Hard concurrency, lock, or cross-crate audits | `Astra (High)` | `Helium (High)` |
| Stateful or runtime module splits | `Astra (High)` + `Sol (High)` | `Helium (High)` |
| Mechanical UI or DTO splits | `Sol (Medium)` or `Helium (Medium/High)` | Default to `Helium` when `Astra` quota is tight |
| Tier 0 docs, skills, and scripts (zero Cargo) | `Helium (Low/Medium)` | — |

- **Circuit Breaker:** Max **2 consecutive retries** on the same borrow-checker, GPUI trait-bound, or Linux CI error. On the second identical failure, **STOP** and escalate to the Principal Architect with the minimal reproduction, root-cause hypothesis, and concrete options.

## 5. Evidence Gate

Paste **raw command output** (not summaries) before requesting any audit:

- `cargo fmt --all -- --check` (when Rust files changed)
- `cargo clippy -p <touched_crates> ... --no-deps --locked -- -D warnings` (when Rust files changed)
- Targeted `cargo test -p <crate> ... --locked` (when Rust files changed)
- `cargo deny check` (whenever `Cargo.toml` or `Cargo.lock` changes, or on full pre-merge audits)
- Tier 0 scripts (`node scripts/check-file-sizes.mjs`, `node .agents/skills/skarn-supply-chain-gate/scripts/check-legacy-refs.mjs --strict`, and `node .agents/skills/skarn-decision-invariants/scripts/check-decision-hygiene.mjs` when applicable)
- `git diff --cached --stat`

## 6. Evaluator-Optimizer Loop (Max 2 Passes)

1. **Pass 1 Critique:** Principal Architect/Judge inspects raw logs and diff, then emits either approval or a Patch Manifest.
2. **Apply & Re-Verify:** Executor applies the Patch Manifest strictly as specified and re-runs only the required verification tier.
3. **Pass 2 Final Check:** Judge performs the final review.
4. **Outcome:** Proceed to human-approved merge or escalate to the Human Owner — no third autonomous loop.

## 7. Poka-Yoke Output Format — Line-Anchored Markdown Patch Manifest

Do **not** emit fragile unified diff chunk headers (`@@ -x,y +a,b @@`) or code embedded inside escaped JSON strings. Use this exact Markdown schema for every directed edit:

````markdown
### Patch <N>
- **File:** `<repo-relative path>`
- **Lines:** `<start>-<end>` (anchor: `<unique surrounding line or symbol>`)
- **Action:** `REPLACE` | `INSERT_AFTER` | `DELETE`
- **Intent:** <one sentence describing the invariant or fix>
- **Target Snippet:**
  ```<lang>
  <exact existing text>
  ```
- **Replacement:**
  ```<lang>
  <exact replacement text, or omit for DELETE>
  ```
- **Verification Command:** `<exact single command to prove the patch>`
````
