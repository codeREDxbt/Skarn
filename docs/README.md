# Skarn documentation

[Skarn](../README.md) / v0.2.1

## Using Skarn

| I want to… | Start here |
| --- | --- |
| Install, verify, update or remove Skarn | [Windows and Linux installation](install.md) |
| Connect a CLI, choose a model or use a worktree | [Session guide](sessions.md) |
| Understand permissions and credential storage | [Workspace trust](../SECURITY.md#workspace-trust-model) |
| Find a release change | [Changelog](../CHANGELOG.md) · [Published builds](https://github.com/codeREDxbt/Skarn/releases) |
| Report a problem | [Public issues](https://github.com/codeREDxbt/Skarn/issues) · [Private security reports](../SECURITY.md) |

## Building Skarn

Start with [development setup and checks](../CONTRIBUTING.md). The [architecture reference](SKARN_REDESIGN_SPEC.md) covers the desktop surfaces and the [evaluation guide](SKARN_FRONTEND_EVAL_SPEC.md) describes layout and interaction checks.

| Source | Responsibility |
| --- | --- |
| [skarn-gpui](../apps/skarn-gpui) | Agents and Editor windows, composer, inspector and settings |
| [skarn-runtime](../crates/skarn-runtime) · [skarn-protocol](../crates/skarn-protocol) | Execution planes, commands, events and shared types |
| [skarn-ai](../crates/skarn-ai) · [skarn-settings](../crates/skarn-settings) | Provider clients, streaming, updates, configuration and key storage |
| [skarn-decision](../crates/skarn-decision) · [skarn-workflow](../crates/skarn-workflow) | Action policies, checkpoints and workflow execution |
| [skarn-core](../crates/skarn-core) · [skarn-fs](../crates/skarn-fs) · [skarn-lsp](../crates/skarn-lsp) | Text buffers, workspace search and language servers |
| [skarn-git](../crates/skarn-git) | Diffs, staging, branches and worktrees |

## Releases and planning

[Design principles](design-principles.md) · [Project goals](project-goals.md)

[Windows packaging](../installer) · [Linux packaging](../packaging/linux) · [Signing procedure](../SIGNING.md) · [Signing policy](../CODE_SIGNING.md) · [Attribution](../THIRD_PARTY_NOTICES.md)

Follow [milestones](https://github.com/codeREDxbt/Skarn/milestones) for scheduled work and [pull requests](https://github.com/codeREDxbt/Skarn/pulls) for changes under review. The [archived design plans](archive/) preserve earlier decisions and proposals. They do not describe the current release.
