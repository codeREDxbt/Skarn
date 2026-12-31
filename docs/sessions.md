# Work with coding agents

[Documentation](README.md) / Sessions

## Connect a provider

Open **Settings → Providers**. A coding plane determines which software runs the task and handles authentication. The model picker selects a model available through that plane.

| Plane | Connection | Setup |
| --- | --- | --- |
| Native Skarn | Provider API | Choose Anthropic, OpenAI, NVIDIA NIM or Gemini and supply your key. For local inference, start Ollama and choose **Local / Ollama**. Use **Custom endpoint** for an OpenAI-compatible server. |
| Claude Agent | `claude` | Sign in through the Claude CLI. |
| Codex | `codex app-server` | Sign in through the Codex CLI. |
| Antigravity | `agy acp` | Use the in-app sign-in for Skarn’s isolated Antigravity profile. |
| Gemini CLI | `gemini --acp` | Authenticate the Gemini CLI. |
| Custom ACP | Agent Client Protocol | Configure a compatible agent command and its arguments. |

If a plane is unavailable, open **Coding Planes** and choose **Re-detect**. If it still shows **Not installed**, use **Install** where available or configure the executable path. Check which account is signed in before starting a task. A native provider key does not sign you into a separate CLI. Before saving credentials, review the [keyring and plaintext fallback](../SECURITY.md#workspace-trust-model).

## Plan, run and review

1. Open the project and start a new conversation. For an independent branch and working directory, choose a Git worktree before starting the task. A worktree separates files but shares the repository and does not sandbox commands.
2. Pick a plane and model in the empty conversation. When **Thinking Effort** appears, choose a level supported by the current model. If a level disappears after switching, check the new model’s options.
3. Use **Shift+Tab** for read-only planning. When ready to make changes, choose a permission mode.

   | Mode | Expected behavior |
   | --- | --- |
   | **Review** | Ask before edits and commands. Start here for unfamiliar projects. |
   | **Auto** | Approve safe work automatically and ask about high-risk actions. |
   | **Autopilot** | Run without asking. Use only when you accept unattended edits and commands. |

4. Send a focused request. Queue a follow-up while the agent works. **Edit** on a sent prompt rewinds conversation history and restores a draft. It does **not** undo edits on disk.
5. Review changed files in Editor. Check the terminal’s working directory before running the project’s tests, especially when using a worktree.

## Follow a running task

- Type `/` to see commands advertised by the connected ACP agent. If it offers `/swarm`, open **Overview** to follow individual workers. Command availability depends on the agent.
- Check the composer for context usage and quota windows when the provider reports them. A missing meter means usage information is unavailable.
- External agents may have their own permissions and network settings. Review those settings before granting access to a workspace.

## Arrange the windows

In **Settings → Workspace → Startup mode**, choose **Agent only**, **Editor only** or **Both**. Override that choice for one launch with `--agents`, `--editor` or `--both`. For example, run `skarn --both` on Linux.

**Settings → Appearance** offers Basalt Dark, Alabaster Daylight and Cordierite Galaxy. The optional Live Browser is available on Windows only.
