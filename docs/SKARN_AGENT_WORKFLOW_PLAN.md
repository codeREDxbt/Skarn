# Skarn Agent Workflow & Reasoning Passthrough Plan (`W1` + `W2` + `W3`)

> **Status:** Approved Architecture Plan (Pass 1) — Execution split across Cards **W1 → W2 → W3**.  
> **Non-Negotiable Invariants:**  
> - **Skarn Studio v3 Craft Gate:** Basalt Dark / Alabaster Daylight / Galaxy Cordierite themes, `Schibsted Grotesk` (400/500/600) + `CommitMono` (400/450; 700 syntax keywords only), zero `--c-*` tokens, zero literal `box-shadow` coordinates, zero `--glow-*`/`--glass-*`/`--grad-*`/`backdrop-filter`, zero `transition: all`, `.tabular-nums` for numeric telemetry, custom v3 SVG icons only. Every new/modified stylesheet must pass `node .agents/skills/skarn-craft-constitution/scripts/css-audit.mjs --strict --strict-no-legacy-c`.  
> - **Skarn Decision & Privacy Invariants:** Respect `local-only` privacy mode at orchestrator/discovery boundaries, scrub API keys and raw base64 image payloads from logs/traces/telemetry, separate trusted policy/rules from untrusted workspace/model inputs, and never hide/collapse pending approvals, high-risk ceilings, blocked tool cards, or active question cards.

---

## A. Per-Model Reasoning Effort Discovery & Native Passthrough (W1 Rust + W2 UI)

### Current Seams & Gaps
- `crates/skarn-ai/src/types.rs`: `ReasoningCapability` is a tri-state enum (`Native | Unsupported | Unknown`). `Model::reasoning_modes()` returns hardcoded UI labels (`"none"`, `"quick"`, `"standard"`, `"max"`), and `normalize_reasoning_effort()` collapses `"xhigh"` and `"max"` into `"high"` while mapping `"quick"`/`"standard"`/`"max"`.
- `crates/skarn-ai/src/client.rs`: `PayloadAdaptation::for_request()` handles OpenRouter (`reasoning: { effort }` / `{ enabled: false }`), DeepSeek/GLM (`thinking: { type }`), and generic `reasoning_effort`, but does not parse OpenRouter `supported_efforts`/`default_effort`/`mandatory`/`supports_max_tokens`, does not query Ollama `/api/show`, and does not cleanly distinguish Anthropic native `effort`/`thinking` vs Gemini 2.5 `thinkingBudget` vs Gemini 3/4 `thinkingLevel`.
- `crates/skarn-protocol/src/lib.rs` & `apps/skarn-desktop/src-tauri/src/sessions.rs`: `ReasoningCapabilityDto` is currently a tri-state enum (`Native | Unsupported | Unknown`), and effort is persisted globally in `apps/skarn-desktop/src-tauri/src/agents_preferences.rs` rather than per-session in `AgentSessionState` (`crates/skarn-ai/src/agent/session.rs`) and `SessionDto`.

### Target Architecture

1. **Structured Capability DTO (`crates/skarn-ai` + `crates/skarn-protocol`)**
   Replace the legacy tri-state `ReasoningCapabilityDto` + `reasoning_modes: Vec<String>` on `ModelDto` (and add `ReasoningProfile` on `skarn_ai::Model`) with:
   ```rust
   #[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
   #[serde(rename_all = "snake_case")]
   pub enum ReasoningKindDto {
       #[default]
       None,
       Toggle,
       Levels,
       Budget,
   }

   #[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
   pub struct ReasoningCapabilityDto {
       pub kind: ReasoningKindDto,
       /// Exact native wire values (e.g. ["low","medium","high","xhigh"]).
       #[serde(default)]
       pub supported_levels: Vec<String>,
       /// Native default level (or "enabled"/"disabled" for toggle), if known.
       #[serde(default, skip_serializing_if = "Option::is_none")]
       pub default_level: Option<String>,
       /// When true, thinking cannot be disabled (hide "none" / off option).
       #[serde(default)]
       pub mandatory: bool,
       /// True for Custom OpenAI-compatible endpoints allowing unverified passthrough.
       #[serde(default)]
       pub supports_custom_passthrough: bool,
   }
   ```
   Also carry `supports_vision: bool` on `Model` / `ModelDto` (discovered from OpenRouter `architecture.input_modalities`, Ollama `/api/show` `capabilities`, or known direct provider family tables) so `AgentComposer` can warn truthfully on non-vision models.

2. **Live Discovery & Model-Family Capability Resolver (`crates/skarn-ai/src/reasoning.rs`)**
   - **OpenRouter (`openrouter.ai`):** Parse `supported_efforts` (and nested `reasoning.supported_efforts`), `default_effort`, `mandatory` (or `reasoning_mandatory`), `supports_max_tokens`, and `supported_parameters` directly from `/v1/models` metadata. Map `supported_efforts` verbatim into `supported_levels`, preserving `"xhigh"`, `"max"`, `"minimal"`, `"none"`.
   - **Ollama (`11434` / `ollama`):** After `/api/tags` or `/v1/models`, query `POST {base}/api/show` (`{ "model": id }`) with bounded timeouts and an in-memory cache (`HashMap<String, CachedOllamaShow>`). Extract `capabilities` (`"thinking"`, `"vision"`) and `thinking.values` / `thinking.default` when present, gracefully falling back to model-family inference (`qwen3`, `deepseek-r1`, `gpt-oss`, etc.) if omitted or unreachable.
   - **Direct Provider Family Tables & Effort Passthrough Precision:**
     - **OpenAI:**
       - `o1` / `o3` / `o4-mini`: `Levels`, `["low", "medium", "high"]`, `default_level: "medium"`, `mandatory: true`, wire `reasoning_effort`.
       - `gpt-5` (non-chat): `Levels`, `["minimal", "low", "medium", "high"]`, expanding to include `"none"` and `"xhigh"` for `gpt-5.1` / `gpt-5.2` / `gpt-5.3` / codex / pro models (`["none", "minimal", "low", "medium", "high", "xhigh"]`). `gpt-5-chat*`, `gpt-4o`, `gpt-4.1`, `gpt-4`, `gpt-3.5`: `None`.
     - **Anthropic (`api.anthropic.com` / `claude-*`):**
       - `claude-opus-4-6` / `claude-sonnet-4-6` / `claude-4.6` / `claude-4.7+`: `Levels`, `["low", "medium", "high", "xhigh", "max"]` (Opus/4.6+/4.7+ exact supported set; Sonnet/Haiku `["low", "medium", "high"]` or `["low", "medium", "high", "max"]` per family), `mandatory: false`. **Never send `"none"` or `"minimal"` to Anthropic** — omit effort/thinking fields completely if `"none"`/`"default"` is requested or legacy-persisted.
       - `claude-3-7*` / `claude-3.7*`: `Toggle` / `Budget` (`thinking: { type: "enabled", budget_tokens }` when on; omitted when off).
       - `claude-3-5*`, `claude-3-*`: `None`.
     - **Google Gemini:**
       - `gemini-2.5-pro`: `Budget`, `["low", "medium", "high"]`, `mandatory: true` (cannot disable thinking; wire `thinkingBudget` on native `/v1beta` or `reasoning_effort` on `/v1beta/openai`).
       - `gemini-2.5-flash` / `2.5-flash-lite`: `Budget`, `["none", "low", "medium", "high"]`, `mandatory: false`.
       - `gemini-3*`: `Levels`, `["minimal", "low", "medium", "high"]` (Pro mandatory, Flash optional), wire `thinkingLevel` / `reasoning_effort`.
       - `gemini-4*`: `Levels`, `["low", "medium", "high", "xhigh"]` (Pro mandatory where applicable). **Omit `"minimal"` on Gemini 4** (unsupported) and omit field when `"default"`.
       - `gemini-1.*`, `gemini-2.0*` (non-thinking): `None`.
     - **DeepSeek & GLM:**
       - `deepseek-reasoner` / `deepseek-r1`: `Toggle`, `mandatory: true`, wire `thinking: { type: "enabled" }`.
       - `deepseek-v3.1` / `3.2` / `deepseek-chat`, `glm-4.5` / `4.6` / `4.7` / `5` / `z1`: `Toggle`, `mandatory: false`, wire `thinking: { type: "enabled" | "disabled" }`.
     - **Custom OpenAI-Compatible:** `supports_custom_passthrough: true`. Passes selected `reasoning_effort` verbatim (omits when unset/`"default"`), preserving `PayloadAdaptation::adapt_on_rejection()` HTTP 400/422 retry safety net.
   - **Legacy Normalization & Zero HTTP 400 Guarantee:**
     - Normalize legacy persisted `"quick"` -> `"low"`, `"standard"` -> `"medium"`, `"max"` -> `"high"` (or `"max"` when the model explicitly lists `"max"` in `supported_levels`, e.g. Anthropic Opus / OpenRouter).
     - Validate normalized value against the resolved `ReasoningCapabilityDto`: if `kind == None`, `mandatory` conflicts with `"none"`, value equals `"default"`, or value is unsupported (e.g. `"none"`/`"minimal"` on Anthropic, `"minimal"` on Gemini 4), **omit the wire field completely** (and clamp/fallback gracefully on legacy restore without failing requests).

3. **Per-Session Persistence**
   - Add `reasoning_effort: Option<String>` to `AgentSessionState` (`state.json`), `ChatSession`, `SessionDto`, `AgentSessionLiveDto`, and `SetSessionReasoningEffort { session_id: SessionId, effort: Option<String> }` in `skarn-protocol`.
   - Switching effort in Session A writes only to Session A (preserving prompt caches in Session B). New sessions seed their initial effort from `AgentPreferences` (validated against the active model's capability), then remain independently pinned to that session.

4. **UI Behavior ("Live or Absent", W2)**
   - In `AgentComposer.tsx`:
     - `kind === 'none'` and `!supports_custom_passthrough`: **hide** the effort control entirely.
     - `kind === 'toggle'`: render a crisp tactile `Thinking` toggle pill (locked `Thinking: On` state with explanatory tooltip when `mandatory === true`).
     - `kind === 'levels' | 'budget'`: populate the menu strictly with `supported_levels` (plus `Default` / `Off` only when `!mandatory`), marking `default_level` with a subtle `Default` badge and preserving exact native labels (`Low`, `Medium`, `High`, `XHigh`, `Max`, `Minimal`, `Off`).
     - Custom endpoint (`supports_custom_passthrough && kind === 'none'`): show optional `Default | Low | Medium | High | XHigh` passthrough selector.

---

## B. First-Class Live Task List Feature (W1 Protocol/Tools + W2 UI)

### Current Seams & Audit
- `crates/skarn-ai/src/agent/plan.rs` & `router.rs`: `todo_write` (`manage_todo` alias) and `todo_read` store `Vec<TodoItem>` (`id`, `title`, `status: Pending | InProgress | Completed`) in `PlanStore` (`todos.json`) and emit `AgentEvent::TodosChanged`.
- Gaps: `TodoItem` / `TodoDto` lack `active_form: Option<String>`, `updated_at: u64`, and `Blocked` status (`pending | in_progress | completed | blocked`); `agent-store.ts` has unbacked local-only todo mutation methods (`updateTodoStatus` / `addTodo` / `removeTodo`); and Code Editor dock hides todos behind the `Plan` tab.

### Agent-Driven vs User-Editable Boundary
- **Agent-Driven (Tool Sync):** `todo_write` / `manage_todo` remains the agent's structured tool (`<= 64` items), extended to accept optional `active_form` (present-continuous label for `in_progress` display) and `status: "blocked"`. Backend stamps `updated_at`, persists atomically to `todos.json`, and emits `TodosChanged`.
- **User-Editable (Explicit Typed Commands):** Users can toggle task completion (`pending <-> completed`), add a manual checklist item, or clear completed/all tasks via two new `FrontendCommand` variants:
  - `ToggleSessionTask { session_id: SessionId, task_id: String, status: TodoStatusDto }`
  - `MutateSessionTasks { session_id: SessionId, op: TaskMutationOp }` (`Add { title }`, `ClearCompleted`, `ClearAll`)
  - Both mutate `session.plan_store` + `todos.json` in Rust and emit `TodosChanged`, ensuring agent `todo_read` and compaction summaries stay 100% consistent with user edits (remove dead local-only mutations in `agent-store.ts`).

### `AgentTaskList.tsx` Design (Shared in Code Editor Dock & Agents Window)
- Pinned cleanly above `AgentComposer` inside `AgentConversationSurface.tsx` (`presentation="sidebar"` and `presentation="agents"`), hidden when `todos.length === 0`.
- **Collapsed Machined Bar (~32px height, `--ink-mid`, 1px `--grid-minor` seam):**
  - Concentric SVG stroke progress arc (14×14px custom v3 SVG) + `.tabular-nums` count (`3 / 7`).
  - Active task label showing `active_form ?? title` of the `in_progress` item (or next `pending` / `"All tasks complete"`).
  - Expand/collapse chevron toggle + `Clear done` quick action when completed items exist.
- **Expanded Checklist Drawer (scrollable, max-height ~200px):**
  - Interactive status toggle button with custom v3 SVG icons for `pending`, `in_progress`, `completed`, and `blocked`, task title, `active_form` sublabel, inline `+ Add task` input, and `Clear done` button.

---

## C. Chat Thread History Sidebar/Drawer in the Code Editor Window (W2 UI + W1 Metadata)

### Current Seams & Gaps
- `AgentSessionTabs.tsx` in the Code Editor dock clips past ~4 tabs and lacks search, status filtering, pin/rename/delete management, or durable `.selora/agent-sessions/` thread access. `SessionDto` lacks `updated_at`, `created_at`, `model_id`, `branch_name`, and `pinned`.

### Design
1. **Protocol Metadata (W1):**
   - Extend `SessionDto` (serde-defaulted, additive) with `created_at: Option<u64>`, `updated_at: Option<u64>`, `model_id: Option<String>`, `branch_name: Option<String>`, `pinned: bool`, and `reasoning_effort: Option<String>`.
   - Add `SetSessionPinned { session_id: SessionId, pinned: bool }` command (persisted in `state.json`) so pin state syncs across both windows.
2. **Code Editor Dock Thread History Drawer (`AgentThreadDrawer.tsx`, W2):**
   - Toggled via a custom Studio v3 SVG history icon button in `AgentConversationSurface` header (`presentation="sidebar"`) and **`Ctrl+Shift+H`** (`skarn.toggleAgentThreadHistory` in `commands.ts` — verified free across both `editor` and `agents` scopes).
   - Features: auto-focused search input (`Esc` closes), filter pills (`All | Running | Needs Attention | Pinned`) with `.tabular-nums` counts, pinned-first + recency sorting, relative timestamps, live status pips (`--ok` running, `--warn` needs approval, `--err` error), model chip, inline rename (`RenameSession`), pin/unpin (`SetSessionPinned`), delete (`DeleteSession`), `+ New Thread` (`NewSession`), and 1-click `SwitchSession` directly inside the Code Editor dock.

---

## D. Claude Code–Caliber Agent-Focused Window (`AgentsWorkspaceShell`, W3 UI)

### Target Workstation Upgrade (100% Skarn Studio v3)
1. **Left Multi-Session Sidebar (`AgentsNavigationRail.tsx`):**
   - Project/branch grouping, filter pills (`All | Run | Attn | Pin` with `.tabular-nums`), live running/needs-approval/error pips, `+ New Session` (`Ctrl+N`), and **`Ctrl+Tab` / `Ctrl+Shift+Tab`** keyboard session cycling (`skarn.agentsNextSession`, `skarn.agentsPrevSession` in `agents` scope).
2. **Center Focused Stream (`AgentConversationSurface.tsx` + `AgentExecutionFeed.tsx`):**
   - Pinned collapsible shared `AgentTaskList.tsx` above `AgentComposer` (replacing the duplicate static `agents-plan-summary-card`).
   - **Transcript Density Toggle (`Normal | Verbose | Summary`, cycled with `Ctrl+O`):**
     - `Normal` (default): Collapses consecutive routine read/search tool calls (`read_file`, `list_dir`, `fuzzy_find`, `search_files`) into a scannable expandable summary pill while keeping edits, writes, bash, diffs, and checkpoints prominent.
     - `Verbose`: Displays every tool card and reasoning block inline.
     - `Summary`: Highlights user prompts, final assistant replies, turn checkpoint summaries, and modified-file diff chips.
     - **Density Safety Invariant:** `Normal` and `Summary` modes **MUST NEVER** collapse or hide pending approvals (`status === 'needs_approval'`), high-risk ceilings (`risk === 'high' | 'critical'`), blocked tool cards (`policyBlocked === true`), or active `AgentQuestionCard` / `AgentPlanCard` items.
3. **Collapsible Right Context Pane (`AgentsContextPane.tsx`) + Quick Terminal (`Ctrl+J`):**
   - Four tabs: `Changes` (live diff review for session/workspace changes), `Tasks` (full expanded task board synced with `PlanStore`), `Files`, and `Rules` (`AGENTS.md` / `.skarn/rules` trust boundary).
   - **Quick Terminal Drawer (`Ctrl+J` in `agents` scope):** Collapsible bottom terminal panel inside `AgentsWorkspaceShell` reusing the existing terminal bridge without cluttering the stream.
   - Update `validateKeymapConflicts` in `commands.ts` to validate `editor` and `agents` scopes independently so `agents`-scoped chords (`Ctrl+B`, `Ctrl+J`, `Ctrl+O`, `Ctrl+Tab`, `Ctrl+Shift+Tab`, `Ctrl+N`) never collide with `editor` chords.

---

## E. Image Copy-Pasting Fix in Agent Chat Box (W1 Backend + W2 Composer UI)

### Observed Root Cause
1. `AgentComposer.tsx` has no `onPaste` handler on `<textarea className="composer-textarea">`, and `handleDrop` rejects anything lacking an on-disk workspace-relative `file.path`.
2. `AttachmentKindDto` (`crates/skarn-protocol/src/lib.rs`) only accepts `File | Selection | Symbol` with mandatory `WorkspacePath`.
3. `ChatMessage.content` (`crates/skarn-ai/src/types.rs`) is plain `String` only (no multimodal image content parts).

### Tightened Fix Specification
1. **Strict Bounds & Allowlist (Both Rust + Frontend):**
   - MIME allowlist: `image/png`, `image/jpeg`, `image/webp`, `image/gif` only (reject SVGs/other MIME types).
   - Max decoded image size: **5 MB** (`5 * 1024 * 1024` bytes) per image.
   - Max images per message: **4** images per `AgentRequestDto` / message.
2. **Scrubbing & Telemetry Redaction:**
   - Never serialize raw base64 data URLs or decoded image bytes into logs, `DecisionTraceDto`, `DecisionTelemetrySink`, error messages, or `Debug` impls — emit `[image: <mime>, <bytes>B]` summaries only.
3. **Native Multimodal Mapping per Provider (`crates/skarn-ai/src/client.rs`):**
   - **OpenAI / OpenRouter / Custom:** `content: [{ "type": "text", "text": ... }, { "type": "image_url", "image_url": { "url": "data:<mime>;base64,<data>" } }]`.
   - **Anthropic (`api.anthropic.com`):** `content: [{ "type": "text", "text": ... }, { "type": "image", "source": { "type": "base64", "media_type": "<mime>", "data": "<b64>" } }]`.
   - **Google Gemini (native `/v1beta` vs `/v1beta/openai`):** `inline_data: { "mime_type": "<mime>", "data": "<b64>" }` on native Gemini, or `image_url` on `/v1beta/openai` compat.
   - **Ollama (`/api/chat` or compat):** `images: ["<b64>", ...]` on Ollama native `/api/chat` or `image_url` on `/v1/chat/completions`.
4. **Frontend UX (`AgentComposer.tsx` + `draft-store.ts`):**
   - Add `onPaste` handler reading `e.clipboardData.items` for allowed image MIME types, validating decoded size `<= 5 MB` and count `<= 4`, storing bounded image attachments on `AgentDraft`, rendering crisp thumbnail preview chips with remove buttons above the textarea, and allowing image+text or image-only sends.
   - **Vision Capability Warning:** If the active model's `supports_vision` is `false` (or unknown non-vision), display a clear, non-blocking warning banner in `AgentComposer` (using `--warn-well` / `--warn`) instead of silently dropping pasted images.

---

## F. Exact 3-Card Execution Split & Verification

### Card W1 — Rust Reasoning Passthrough, Task/Session Protocol & Multimodal Image Backend
**Owned Files:**
- `crates/skarn-ai/src/reasoning.rs` *(NEW)*
- `crates/skarn-ai/src/types.rs`
- `crates/skarn-ai/src/client.rs`
- `crates/skarn-ai/src/agent/plan.rs`
- `crates/skarn-ai/src/agent/session.rs`
- `crates/skarn-ai/src/agent/router.rs`
- `crates/skarn-ai/src/agent/turn.rs`
- `crates/skarn-protocol/src/lib.rs`
- `apps/skarn-desktop/src-tauri/src/sessions.rs`
- `apps/skarn-desktop/src-tauri/src/commands.rs`

**Verification (W1):**
- `cargo test -p skarn-ai`: unit + wiremock tests for OpenRouter metadata parsing, Ollama `/api/show` caching + fallback, family resolver precision (`xhigh` on OpenAI/OpenRouter/Anthropic 4.6+/Gemini 4; omitting `none`/`minimal` on Anthropic and `minimal` on Gemini 4; legacy `"standard"`/`"quick"`/`"max"` normalization), HTTP 400 omission, `TodoItem` `active_form`/`blocked`, multimodal provider payloads (`image_url`, Anthropic `image`, Gemini `inline_data`, Ollama `images`), 5 MB / 4-image / MIME validation, and base64 log/trace scrubbing.
- `cargo test -p skarn-protocol -p skarn-desktop`: serde round-trips and `sessions.rs` integration tests for per-session effort isolation, pin persistence, user task commands, and image attachment bounds/redaction.

### Card W2 — Dynamic Effort UI, Live Task List, Editor Thread History Drawer & Image Paste UI
**Owned Files:**
- `apps/skarn-desktop/frontend/src/bridge/bridge.ts`
- `apps/skarn-desktop/frontend/src/features/agent/types.ts`
- `apps/skarn-desktop/frontend/src/features/agent/agent-store.ts`
- `apps/skarn-desktop/frontend/src/features/agent/draft-store.ts`
- `apps/skarn-desktop/frontend/src/features/agent/components/AgentComposer.tsx`
- `apps/skarn-desktop/frontend/src/features/agent/components/AgentTaskList.tsx` *(NEW)*
- `apps/skarn-desktop/frontend/src/features/agent/components/agent-task-list.css` *(NEW)*
- `apps/skarn-desktop/frontend/src/features/agent/components/AgentThreadDrawer.tsx` *(NEW)*
- `apps/skarn-desktop/frontend/src/features/agent/components/agent-thread-drawer.css` *(NEW)*
- `apps/skarn-desktop/frontend/src/features/agent/components/AgentConversationSurface.tsx`
- `apps/skarn-desktop/frontend/src/features/keymap/commands.ts` & `use-shortcuts.ts`
- `apps/skarn-desktop/frontend/src/components/icons/v3-icons.tsx` & `v3-registry.tsx`
- `apps/skarn-desktop/frontend/src/styles/agent.css`

**Verification (W2):**
- Vitest suites: dynamic effort UI (`none` hidden, `toggle`, exact `levels` + `mandatory` hides `none`), `AgentTaskList` collapse/expand + command dispatch, `AgentThreadDrawer` search/filter/pin/rename/switch, `AgentComposer` `onPaste` image validation (MIME/5 MB/4 max) + non-blocking non-vision warning, `commands.conflicts.test.ts` (`Ctrl+Shift+H`).
- `node .agents/skills/skarn-craft-constitution/scripts/css-audit.mjs --strict --strict-no-legacy-c`

### Card W3 — Claude Code–Caliber Agent-Focused Window (`AgentsWorkspaceShell`)
**Owned Files:**
- `apps/skarn-desktop/frontend/src/features/agents-workspace/AgentsNavigationRail.tsx` & `agents-navigation-rail.css` & `session-navigation.ts`
- `apps/skarn-desktop/frontend/src/features/agents-workspace/AgentsContextPane.tsx` & `agents-context.css`
- `apps/skarn-desktop/frontend/src/features/agents-workspace/AgentsWorkspaceShell.tsx` & `agents-workspace.css` & `AgentsWindowApp.tsx` & `agents-workspace-store.ts` & `AgentsWorkspaceHeader.tsx`
- `apps/skarn-desktop/frontend/src/features/agent/components/AgentExecutionFeed.tsx` & `AgentConversationSurface.tsx`
- `apps/skarn-desktop/frontend/src/features/keymap/commands.ts` & `commands.conflicts.test.ts` & `commands.agents.test.ts`

**Verification (W3):**
- Vitest suites: `AgentsNavigationRail.test.tsx`, `AgentsContextPane.test.tsx` (`Tasks` tab), `AgentsWorkspaceShell.test.tsx` (`Ctrl+J` terminal), `AgentExecutionFeed` density (`Normal | Verbose | Summary` via `Ctrl+O` + Density Safety Invariant proving pending approvals, high-risk ceilings, blocked cards, and active `AgentQuestionCard` items are never collapsed/hidden), scope-aware `commands.conflicts.test.ts` & `commands.agents.test.ts` & `use-shortcuts.agents.test.tsx`.
- `node .agents/skills/skarn-craft-constitution/scripts/css-audit.mjs --strict --strict-no-legacy-c`
- `node .agents/skills/skarn-decision-invariants/scripts/check-decision-hygiene.mjs`
