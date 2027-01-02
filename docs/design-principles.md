# Design principles

Use these decisions when reviewing a change. [Project goals](project-goals.md)
define which changes belong in each release.

## Defaults and trade-offs

- **Local-first.** Keep workspace state and orchestration on the desktop.
  A user can choose a remote model without moving workspace management to a service.
- **Paths-only privacy for file references.** Send path metadata and leave file
  bodies on disk. An external label grants no read access. Explicit image
  attachments follow the [separate image rules](ARCHITECTURE.md#attachment-boundary).
- **Zero vendor lock-in.** Users can switch between Codex, Claude and Antigravity.
  Keep protocol quirks in each plane adapter and model selection separate from
  execution mode. Expose capability differences where they affect a choice.
- **Motion: Expressive** by default. Offer **Calm** and **Reduced**. Honor the
  OS reduced-motion setting by snapping to the final state. Stop requesting
  frames when motion settles, even if a panel stays open.
- **Safety takes priority over continuity.** Lose a warm process when stream
  framing becomes ambiguous. If approval cannot be verified, stop the tool.

## Hard limits

- Get owner approval in Figcraft or Figma before coding any new UI.
- Never block the UI thread. Run Git, preference writes and image processing
  in the background. Apply results through events and redraw on change.
- Keep `gpui` out of `crates/*`. The desktop shell owns rendering and input.
- No `include!` shortcuts to pass the 800 production LOC limit. Split modules
  by responsibility and keep mechanical splits separate from cleanup.
- No new `#[allow]` without an explicit waiver. Explain the exception on the
  smallest affected item and lower the ratchet when the exception disappears.
- No unrequested abstractions. Fix the observed failure in the owning module.

## Debloat Priority Ladder

Follow the [workflow](../.agents/WORKFLOW.md) in order, one crate per cleanup PR.

1. **Delete** dead paths and unused exports.
2. **Simplify** remaining control flow and narrow visibility.
3. **Optimize** only where measurements still show a bottleneck.
4. **Automate** a repeatable check once the rule is proven.
