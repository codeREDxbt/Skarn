---
name: skarn-verify-loop
description: Use when planning and verifying Skarn changes to bound retries and capture proven fixes for recurring failures.
---

# Bounded self-improving verify loop

## Plan
Before editing, list the exact files, the interfaces you may change, what stays
out of scope, and the invariants the change must preserve.

## Verify
Follow the [4-Tier Verification Ladder](../../../AGENTS.md) for the change.
Tier 0 docs and scripts require no Cargo invocations. For Rust, designate one
verifier to run the applicable checks after workers finish. Use `--no-deps --locked`
for Clippy, omit `--target-dir`, and keep build settings stable.

## Circuit break (hard cap of 2)
After the first failure, inspect the diagnostic and test one targeted fix.
If the exact same compiler, borrow or lifetime, Clippy, or test failure occurs
twice in a row, **STOP**. Do not run a third attempt. Report the minimal
reproduction, the root-cause hypothesis, and concrete options for proceeding.

## Reflect
Only after verifying the fix for a non-obvious, recurring root cause, append
1–2 lines to [engineering lessons](../../../docs/LESSONS.md) explaining the
trigger and how to prevent it. Skip typos and one-off mistakes.
