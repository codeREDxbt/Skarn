<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/skarn-wordmark-dark.svg">
    <img src="assets/brand/skarn-wordmark-light.svg" alt="Skarn" width="264">
  </picture>
  <h3>Run coding agents and review their changes side by side.</h3>
  <p>Native desktop app for Windows and Linux &nbsp;·&nbsp; Rust + GPUI &nbsp;·&nbsp; MIT</p>
  <p>
    <a href="https://github.com/codeREDxbt/Skarn/releases/latest"><strong>Download</strong></a> &nbsp; / &nbsp;
    <a href="#install">Install</a> &nbsp; / &nbsp;
    <a href="#first-session">First session</a> &nbsp; / &nbsp;
    <a href="docs/README.md">Guides</a> &nbsp; / &nbsp;
    <a href="CHANGELOG.md">Changelog</a>
  </p>
  <img src="docs/assets/skarn-slash-commands.png" alt="The Skarn composer showing Antigravity slash commands, remaining quota and model selection" width="790">
</div>

Skarn gives you two windows on the same project. In **Agents**, choose a model, queue follow-ups and watch a task run. In **Editor**, inspect the diff, edit files and run checks in the terminal. Give a session its own Git worktree when you want to keep its changes separate.

## New in v0.2.1

This guide covers the [v0.2.1 source tag](https://github.com/codeREDxbt/Skarn/tree/v0.2.1). Check the [latest published version](https://github.com/codeREDxbt/Skarn/releases/latest) before installing. Earlier builds may lack these changes.

| | What changed |
| --- | --- |
| **Claude Agent and Codex** | Choose reasoning effort on supported models. Skarn checks the available levels again when you switch models. |
| **Overview** | Follow individual workers during an ACP `/swarm` task. The panel adapts to the available space. |
| **First launch** | External agents report readiness more reliably. Model selection, popover dismissal and permissions before opening a folder have been fixed. |
| **Linux** | Agent shell commands now use a POSIX shell. Keyring lookups and update installation run off the UI thread to keep Wayland sessions responsive. |

[Compare with v0.2.0](https://github.com/codeREDxbt/Skarn/compare/v0.2.0...v0.2.1)

## Install

Choose one package from the **[latest release](https://github.com/codeREDxbt/Skarn/releases/latest)**, then **[verify your download](docs/install.md)** before running it. Existing users can check **Settings → Updates**.

| System | Download | Installation |
| --- | --- | --- |
| Windows 10 build 17763+ or 11 · x64 | `Skarn-Setup-<version>.exe` | Run the verified `.exe` |
| Debian or Ubuntu · amd64 | `skarn_<version>_amd64.deb` | [Install with apt](docs/install.md#debian-or-ubuntu) |
| Linux · x86_64 | `skarn-<version>-x86_64-linux.tar.gz` | [Install for your user](docs/install.md#linux-archive) |

Linux requires Wayland or X11, a Vulkan driver and glibc 2.35+. The Windows installer lacks an Authenticode signature, so Windows may show **Unknown publisher**. Skarn signs the checksum manifest with Minisign on both platforms.

## First session

1. **Open a project.** Choose a folder you trust. For parallel tasks in a Git repository, select a separate worktree for each session.
2. **Connect an agent.** Open **Settings → Providers**. Use **BYOK · Skarn Native** for an API key or local endpoint, or connect a supported CLI with its own sign-in.
3. **Choose a model and select Review.** Skarn asks before edits and commands in this mode. Try a small task first.

   > Find the entry point for this project. Explain how to run it and point me to the files you used. Leave the files unchanged.

4. **Check the result.** Open the referenced files in Editor. For a follow-up that changes code, inspect the diff and run the relevant tests before committing.

### Choose how to run a task

Skarn calls each connection a **coding plane**. Choose one in the composer before sending your first message.

| Connection | Use it with |
| --- | --- |
| **Native Skarn** | Your API key for Anthropic, OpenAI, NVIDIA NIM or Gemini. Local Ollama and custom OpenAI-compatible endpoints are also supported. |
| **Claude Agent · Codex** | Your Claude or Codex CLI login and the reasoning levels the selected model offers |
| **Antigravity · Gemini CLI · Custom ACP** | Agents that speak the Agent Client Protocol. Type `/` to see commands the connected agent offers. |

<details>
<summary><strong>See the provider settings and a running session</strong></summary>

![Coding plane configuration and native provider settings with private values redacted](docs/assets/skarn-settings-coding-planes.png)

![Agent startup and queued follow-up in the conversation](docs/assets/skarn-launch-emblem.png)

</details>

[Session guide](docs/sessions.md) · [Permissions and key storage](SECURITY.md) · [Installation and removal](docs/install.md)

## Project

- **Build and contribute** — [Development setup](CONTRIBUTING.md) · [Architecture](docs/SKARN_REDESIGN_SPEC.md) · [UI evaluation](docs/SKARN_FRONTEND_EVAL_SPEC.md)
- **Follow development** — [Open issues](https://github.com/codeREDxbt/Skarn/issues) · [Pull requests](https://github.com/codeREDxbt/Skarn/pulls) · [Milestones](https://github.com/codeREDxbt/Skarn/milestones)
- **Report a vulnerability** — [Private disclosure instructions](SECURITY.md#reporting-a-vulnerability)

[MIT license](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md) · [Code of conduct](CODE_OF_CONDUCT.md)
