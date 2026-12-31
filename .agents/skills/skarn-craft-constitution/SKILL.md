---
name: skarn-craft-constitution
description: Apply Skarn's design, interaction and rendering rules when designing or changing Rust GPUI components.
---

# Skarn GPUI craft

Use [GPUI guidance](../../../apps/skarn-gpui/AGENTS.md) and [engineering conventions](../../../docs/CONVENTIONS.md) as the sources of truth for implementation and review.

## Before implementation

- **Deletion before design (Live or Absent).** Remove duplicate controls, invented status values and actions that do nothing.
- Design each new component in Figma or Figcraft and get approval before implementing it in `apps/skarn-gpui`.

## Control design

- Use one permission vocabulary across surfaces. Keep the labels `Read-only`, `Ask before changes`, `Auto-edit` and `Full access`.
- Choose concentric radius tiers from `RADIUS_0` through `RADIUS_PILL`. Reduce the inner radius to account for the inset.
- Use tabular numerals for changing counts, positions, costs and timings so columns stay aligned.
- Define all nine states for each changed core control. Cover default, hover, active, focus-visible, selected, disabled, loading, empty and error.
- Keep keyboard navigation instant. Allow 80 ms for presses, 120 ms for hover feedback and up to 200 ms for panel disclosure. Respect `cx.reduce_motion()` by snapping to the final state.

## Rendering and input

- Require zero idle GPU/CPU draws. Call `window.request_animation_frame()` only while motion remains unsettled. When `is_settled()` is true, snap to the target, call `FrameTickClock::reset()` and stop requesting frames.
- Never drive rendering with fixed 8 ms or 16 ms timers.
- Keep synchronous keyring and D-Bus calls, subprocess waits and heavy `std::fs` walks off the GPUI thread. Never call `block_on(...)` off Tokio.
- Never chain nested `.lock()` calls on the same `std::sync::Mutex`. Use one guard or drop it before locking again.
