# Skarn — Progress & Context Recall

## Current State
- **Branch**: `skarn/migration-baseline`
- **Remote (`origin`)**: `https://github.com/codeREDxbt/Skarn.git`
- **Author/Committer**: `codeREDxbt <228718820+codeREDxbt@users.noreply.github.com>` (history rewritten; no `Co-authored-by:` trailers).
- **Working Tree**: Clean.

## Completed Stages
- **Stage 0–2**: Isolated updater, removed legacy Selora gateway, mechanical rename (`selora` → `skarn`), v1.0.0 identity, consolidated stylesheets, repaired `tokens.css`, enforced region routing, and removed duplicate home views.
- **Stage 3**:
  - Standalone `skarn-decision` Rust kernel with `proptest` proofs and shadow replay.
  - CAS-backed filesystem mutations, live trust tracking, and per-turn checkpoints/undo.
  - 4-mode composer (**Ask**, **Plan**, **Agent**, **Auto**), scoped approval cards, clocked questions, and trace drawer.
  - Multi-session chat, subagent sessions (title-bar pet indicators), and multi-phase workflow scripts with token/cost accounting.
- **Repo Cleanup & Docs**:
  - Removed 9 legacy/internal planning `.md` files (`REBRAND_PLAN.md`, `SELORA_*.md`, `STABILITY_PLAN.md`, `ZCODE_*.md`, `skarn_master_blueprint.md`).
  - Updated `README.md` with honest status, pros/cons, architecture rationale, and next-stage roadmap.

## Planned Next Stages
- Move Explorer deletions to Windows Recycle Bin instead of permanent delete.
- Persist unsaved/dirty editor buffers across restarts.
- Expand LSP coverage beyond Rust and TypeScript.
- Make all editor and workbench shortcuts rebindable.
- Finalize signed `Skarn-Setup` installer releases and automated update verification.
