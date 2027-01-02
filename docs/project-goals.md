# Project goals

## v0.2.3 baseline

The [release](../CHANGELOG.md#023---2027-01-02) closed the structural cleanup.
These counts come from the [v0.2.3 tree](https://github.com/codeREDxbt/Skarn/tree/v0.2.3).

| Measure | Verified baseline |
| --- | --- |
| Rust files above 800 production LOC | 0, with no [size overrides](../scripts/file-size-ratchet.json) |
| [Ratcheted exceptions](../scripts/allow-ratchet.json) | 18 `#[allow]` attributes across 15 files |
| Tests | 1,526 Rust test declarations, counted in source |
| Dependency footprint | 888 package entries in [Cargo.lock](../Cargo.lock) |

## v0.2.4 — Reliable interactive sessions

- **Plane Transport RFC.** Specify a 10–15s `WriteTimeout` and an exclusive
  lease for the Codex usage probe so it cannot race a turn. For Codex, Claude
  and Antigravity, define how to retire and respawn a process when framing
  becomes ambiguous. Include a stalled write and a partial frame as test cases.
- **Tool Safety RFC.** Give expected classifier and allowlist decisions for
  simple, compound and unparseable Bash commands. Require `execute_approved`
  to fail closed on missing or mismatched approval. Show that no command runs.
- **GPUI responsiveness.** Finish the [#105](https://github.com/codeREDxbt/Skarn/pull/105)
  offload. Trace the remaining synchronous Git operations, preference saves
  and composer image processing. None may block the UI thread.
- **Figcraft-first UI/UX audit.** Compare screenshots with approved designs
  at matching dimensions. Record pixel differences in spacing, typography
  and control states. Get approval before implementing new UI.
- **Live smoke test.** Start a session, send a prompt and observe a completed
  streamed reply on each plane. Record results for Codex, Claude and
  Antigravity. All three must pass.

### Not in v0.2.4

Defer autonomous verification, scheduled runs and cross-plane orchestration
to v0.3.0. The EventLog broadcast teardown race across background workers
was already fixed in [#108](https://github.com/codeREDxbt/Skarn/pull/108).

## v0.3.0 — Bounded automation

- **Native autonomous TDD.** Demonstrate a failing test, a fix and a passing
  rerun. With a persistent failure, the verify loop must stop at its retry
  limit and report the failing check.
- **Scheduled Automations.** Demonstrate a run triggered by its schedule
  without manual input and verify that disabling it prevents the next run.
- **Cross-Plane Swarm Orchestration.** Relay work between planes through the
  local `skarn-swarm` MCP server. Saturate the relay channel and subagent
  queues. Verify that both stay within their bounds, apply backpressure and
  coalesce redundant updates while preserving final results.
