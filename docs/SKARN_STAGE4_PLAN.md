# Stage 4 Execution Plan — External Decision Providers, Laya Lifecycle Seam, Full Decision Inspector & Privacy-Safe Telemetry (`S4-1` + `S4-2`)

> **Status:** Approved & Locked (Pass 1 Design Sign-Off Complete).
> **Governing Baseline:** Commit `f89b9c1` (Stage 3 complete; Stage 0–2 complete).
> **Skills & Contracts Enforced:** [SKILL.md](../.agents/skills/skarn-decision-invariants/SKILL.md), [decision-contract.md](../.agents/skills/skarn-decision-invariants/references/decision-contract.md), [skarn-craft-constitution/SKILL.md](../.agents/skills/skarn-craft-constitution/SKILL.md), [SKARN_PHASE0_BRIEF.md](SKARN_PHASE0_BRIEF.md), and [SKARN_STAGE3_PLAN.md](SKARN_STAGE3_PLAN.md).

---

## Locked Owner Decisions & Tightening Rules

1. **Pure Decision Kernel & HTTP Transport Placement:** Keep `crates/skarn-decision` strictly free of `reqwest`. Place `JevDecisionProvider`, `GeminiDecisionsProvider`, `CustomDecisionProvider`, and HTTP Laya download transport in `crates/skarn-ai/src/decision_providers.rs` using the workspace's existing `reqwest` (`rustls-tls`) client conventions (`crates/skarn-ai/src/client.rs`).
2. **Fail-Closed Gemini Free-Tier Guard:** If `gemini_tier_mode == Free` and `!gemini_free_tier_acknowledged`, `GeminiDecisionsProvider` **must refuse dispatch** with an explicit, actionable error (`ProviderError::Unavailable` / typed UI prompt) rather than sending any workspace context under Free-tier data retention and human-review terms.
3. **Custom Endpoint Locality & TLS Guard:** Treat `CustomDecisionProvider` as `ProviderLocality::Cloud` (hard-blocked with zero HTTP requests when `snapshot.local_only == true`) and require `https://` for all non-loopback endpoints (`127.0.0.1`, `::1`, and `localhost` permitted for local/`wiremock` testing).
4. **License & Env Hygiene:** Confirm `cargo deny check licenses` passes when adding `ed25519-dalek` and `wiremock` (dev-dependency) in `Cargo.toml` / `Cargo.lock`. Keep all decision provider API keys (`jev-api-key`, `gemini-decisions-api-key`, `custom-decision-api-key`) strictly in OS Credential Manager (`SERVICE = "skarn-ide"`) with **zero** plaintext `settings.json` fallback and **zero** environment-variable leakage into child processes.

---

## A. Provider Adapters & Routing Architecture

### 1. Laya (Local Default Provider & Lifecycle Seam)

Laya is the default local Tier 2 `DecisionProvider` (`ProviderLocality::Local`), isolated under `%LOCALAPPDATA%\Skarn\laya` (overridable via `SKARN_LAYA_DIR` in tests). No workspace source code is ever uploaded during setup, warm-up, self-test, or inference.

- **`LayaHardwareProbe`** (`crates/skarn-decision/src/laya.rs` + desktop lifecycle host):
  - Inspects OS/arch, logical CPU cores, total/available RAM, GPU/accelerator presence (probe seam without spawning shell strings), and free disk bytes on `%LOCALAPPDATA%\Skarn\laya`.
  - Recommends one of 5 setup profiles: `Recommended`, `CpuOnly`, `GpuAccelerated`, `CustomModel`, or `NotNow`.
- **`LayaRuntimeAdapter` trait + `LayaLifecycleManager`:**
  - **Lifecycle State Machine:** `NotInstalled | Installing { progress_pct, stage } | Ready { version, profile, digest } | Failed { reason }` (every error string passed through `scrub_secrets`).
  - **Resumable Download & Pre-Install Verification:** HTTP transport in `crates/skarn-ai/src/decision_providers.rs` downloads into `%LOCALAPPDATA%\Skarn\laya\staging\<version>.part` with HTTP `Range` resume support (`reqwest` rustls client). `LayaLifecycleManager` in `crates/skarn-decision/src/laya.rs` verifies **both** SHA-256 digest (`sha2`) and Ed25519 cryptographic signature (`ed25519-dalek`) **before** atomic promotion into `versions/<version>/` and pointer update in `active.json`. Any digest or signature failure aborts before install, purges staging, and preserves any previously active version.
  - **Runtime Execution & Control:** Supports `warm_up()`, `self_test()` (evaluates a deterministic canned binary/choice/score sanity probe), `health_check()`, `DecisionCancelToken` cooperative abort, and hard-kill (reusing Windows Job Object `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` process-tree termination if an out-of-process runtime is spawned).
  - **Versioned Update, Rollback & Uninstall:** Keeps `previous_version` metadata in `active.json` for 1-click atomic rollback; uninstall removes `versions/`, `staging/`, and `active.json` cleanly.
  - **Dev/Mock Runtime (`DevMockLayaRuntimeAdapter`):** Implements `LayaRuntimeAdapter` deterministically in-process for Stage 4 end-to-end flows, self-tests, and A/B eval until official Laya distribution URLs, binary packaging, and signing public keys are published.

### 2. TypeSafe Jev (`JevDecisionProvider`, BYOK Cloud)

- **Location & Locality:** `crates/skarn-ai/src/decision_providers.rs`, `ProviderLocality::Cloud`.
- **Endpoint & Auth:** `POST https://api.typesafe.ai/v1/systemone` (configurable base URL override for `wiremock`), `Authorization: Bearer <key>`, `Content-Type: application/json`.
- **Request Translation (`DecisionRequest` → Jev payload):**
  - `model`: `"jev-latest"` (configurable override).
  - `state`: Structured JSON/string separating `trusted_frame` (question + action context) from tagged `untrusted_evidence` (`[trust=<tag>, source=<ref>] <scrubbed_summary>`), ensuring evidence never mutates `trusted_frame`.
  - `questions`: Maps Skarn `DecisionType` (`Binary` → `{"type": "noul", "instructions": ...}`, `Choice` → `{"type": "choice", "instructions": ..., "criteria": {...}}`, `Score` → `{"type": "score", "instructions": ..., "criteria": [...]}`).
- **Response Normalization (strictly inside `JevDecisionProvider`):**
  - Parses `answers.<question_id>` (`noul` float `0.0..=1.0`; `choice` string + `probabilities` map; `score` numeric + `probabilities` map) and `usage.{input_tokens, output_tokens}`.
  - Rejects non-finite floats (`NaN`/`Inf`), out-of-range probabilities, or missing required answer keys as `ProviderError::InvalidOutput` (causing bounded escalation rather than silent bypass).
  - Secret hygiene: `Debug` impl prints `[REDACTED]` for API key; all reqwest/status errors pass through `scrub_secrets_with_keys`.

### 3. Google Gemini Decisions API (`GeminiDecisionsProvider`, BYOK Cloud)

- **Location & Locality:** `crates/skarn-ai/src/decision_providers.rs`, `ProviderLocality::Cloud`.
- **Endpoint & Auth:** `POST https://generativelanguage.googleapis.com/v1beta/decisions`, header `x-goog-api-key: <key>` (`scrub_secrets_with_keys` updated in `crates/skarn-decision/src/lib.rs` to scrub `x-goog-api-key` alongside `Authorization`, `x-api-key`, `AIza*`, and `sk-*`).
- **Payload & Primitives:**
  - `model`: `"gemini-decision-1"` (configurable).
  - Supports `noul`, `choice` (2–255 options via `criteria` map), and `score` (2–255 ordered rubric levels via `criteria` array, returning `score`, `legend`, `probabilities`, and `confidence`).
  - Parses `answers.<question_id>` and `usage.{total_tokens, total_input_tokens, input_tokens_by_modality, total_output_tokens}` (verified `total_output_tokens == 0`).
- **Pricing & Fail-Closed Data-Retention Guard:**
  - **Cost Estimator:** Calculates `$0.10 / 1M` input tokens (`total_input_tokens * 0.10 / 1_000_000.0`) on Paid tier and `$0.00` output cost (`0` output tokens).
  - **Fail-Closed Free-Tier Guard (Tightening Rule #2):** Stores `gemini_tier_mode` (`free` | `paid`) and `gemini_free_tier_acknowledged: bool` in settings. If `gemini_tier_mode == Free && !gemini_free_tier_acknowledged`, `GeminiDecisionsProvider::decide` refuses dispatch immediately (before any HTTP request) with an explicit actionable error instructing the user to either acknowledge Free-tier review/retention terms or switch to Paid tier. Paid tier surfaces the 55-day abuse-monitoring retention and no-ZDR notice.

### 4. Custom Decision Provider Seam (`CustomDecisionProvider`)

- **Location & Locality:** `crates/skarn-ai/src/decision_providers.rs`, strictly `ProviderLocality::Cloud` (Tightening Rule #3: hard-blocked with zero HTTP requests when `snapshot.local_only == true`).
- **TLS & Loopback Enforcement (Tightening Rule #3):** Rejects non-`https://` endpoint URLs unless the host is an explicit loopback host (`127.0.0.1`, `::1`, `localhost`) for local/`wiremock` testing.
- **Contract:** Optional structured-decision config (`custom_decision`: `endpoint_url`, `model_id`, `auth_header_mode`: `bearer | x_api_key`, optional keyring entry `custom-decision-api-key`). Enforces the normalized structured-decision JSON contract (`noul` / `choice` / `score` + probabilities) and **never** wraps generic `/v1/chat/completions` prose endpoints into `DecisionProvider`.

### 5. Routing & Bounded Escalation (`DecisionOrchestrator`)

```mermaid
flowchart LR
    Req["DecisionRequest + WorkspaceSnapshot"] --> T1{"Tier 1 Deterministic?"}
    T1 -- Yes (0 hops, <=250ms) --> Val["Schema & Policy Gate"]
    T1 -- No --> Loc{"snapshot.local_only?"}
    Loc -- true --> LayaOnly["Laya Local (Hop 1, <=1500ms)"]
    LayaOnly -- ok --> Val
    LayaOnly -- fail/low-conf --> EscT3["Tier 3 General LLM (Blocked Cloud)"]
    Loc -- false --> Pref["Workspace Provider Preference Order"]
    Pref --> P1["Candidate 1: Laya / Jev / Gemini / Custom (Hop 1)"]
    P1 -- ok & calibrated --> Val
    P1 -- unavailable/timeout/low-conf --> P2{"Hop 2 Allowed? (MAX_DECISION_HOPS = 2)"}
    P2 -- "Next Tier 2 (or direct Tier 3)" --> P2Run["Candidate 2 or Tier 3 Handoff"]
    P2Run --> Val
```

- **Explainable Routing:** `RoutingExplanation` records `selected_tier`, `candidate_tiers`, `provider_id`, `model_id`, `hop_count` (`<= MAX_DECISION_HOPS = 2`), `privacy_blocked_cloud`, `reason_code`, and `fsm_path`.
- **Workspace Provider Preferences:** Ordered provider preference list (`["laya", "jev", "gemini", "custom"]` global default, overridable per workspace).
- **`local_only` Boundary Enforcement:** Checked before **any** cloud provider dispatch; if `snapshot.local_only == true`, all `ProviderLocality::Cloud` providers (including `CustomDecisionProvider`) are skipped with zero HTTP calls (`privacy_blocked_cloud = true`, `reason_code = "blocked_by_local_only"`).
- **Deadlines & Cancellation:** Clamped per-tier deadlines (`TIER1_DEADLINE_MS = 250ms`, `TIER2_MAX_DEADLINE_MS = 1500ms` or bounded user override `<= 5000ms` for cloud calls) and `DecisionCancelToken` wired into `tokio::select!` around HTTP/Laya futures.

---

## B. Card S4-1 Manifest (Rust Backend, Keyring, Telemetry & A/B Eval — Commit 1)

1. **`Cargo.toml` / `Cargo.lock`:**
   - Add `ed25519-dalek` under `[workspace.dependencies]` (and `wiremock` dev-dependency where needed), confirming `cargo deny check licenses` passes cleanly.

2. **`crates/skarn-decision` (zero `reqwest`):**
   - **[MODIFY] `src/lib.rs`:** Add `"x-goog-api-key"` to `scrub_secrets_with_keys`; export new Stage 4 modules (`laya`, `telemetry`, `eval`).
   - **[MODIFY] `src/types.rs`:** Add `ProviderUsage` (`input_tokens`, `output_tokens`, `estimated_cost_usd`), candidate probability entries, and `DecisionProviderPreference`.
   - **[MODIFY] `src/orchestrator.rs`:** Support ordered provider preferences, bounded Hop-1 → Hop-2 Tier 2 fallback or direct Tier 3 escalation (`hop_count <= MAX_DECISION_HOPS = 2`), per-provider deadlines, and recording candidate providers considered + privacy block reasons.
   - **[NEW] `src/laya.rs`:** `LayaHardwareProbe`, `LayaInstallProfile`, `LayaLifecycleState`, `LayaDownloader` async trait (implemented in `skarn-ai`), `LayaRuntimeAdapter` trait, `DevMockLayaRuntimeAdapter`, `LayaLifecycleManager` (staging, SHA-256 + Ed25519 signature verification before install, versioned install/rollback/uninstall, warm-up/self-test/health/cancel).
   - **[NEW] `src/telemetry.rs`:** Privacy-safe `DecisionTelemetrySink` (ring buffer + optional `%LOCALAPPDATA%\Skarn\telemetry\decisions.jsonl` rotation). Stores only `trace_id`, `timestamp_ms`, `provider_id`, `model_id`, `decision_type`, `confidence_bucket` (`lt_0_50 | 0_50_0_80 | 0_80_0_95 | gte_0_95`), `latency_ms`, `validation_outcome`, `approval_outcome`, `escalation_outcome`, `verification_outcome`, `estimated_cost_usd`. **Zero** API keys, headers, workspace paths, or source snippets.
   - **[NEW] `src/eval.rs`:** Isolated offline A/B evaluation runner extending `shadow.rs` to compare multiple `DecisionProvider` instances (`laya-dev`, `jev-fixture`/`jev-live`, `gemini-fixture`/`gemini-live`) over a labeled golden dataset, producing per-provider `ConfusionMatrix`, ECE, latency `p50`/`p95`, cost estimate, and Tier-3 call reduction — completely isolated from `DecisionTelemetrySink`.

3. **`crates/skarn-settings`:**
   - **[MODIFY] `src/keyring.rs`:** Add `JEV_ENTRY = "jev-api-key"`, `GEMINI_DECISIONS_ENTRY = "gemini-decisions-api-key"`, `CUSTOM_DECISION_ENTRY = "custom-decision-api-key"` under `SERVICE = "skarn-ide"`. **Strictly OS Credential Manager only** (explicitly excluded from `fallback_path_in` so there is zero plaintext fallback on disk, zero `settings.json` persistence, and zero child-process env injection).
   - **[MODIFY] `src/settings.rs`:** Add `DecisionProviderSettings` (Laya install profile & active version metadata, Jev enabled/model/base_url, Gemini enabled/model/`tier_mode`/`free_tier_acknowledged`, Custom decision enabled/endpoint/model/`auth_header_mode`, global `provider_order: Vec<String>`, per-workspace `provider_order` override). Never store decision keys here.

4. **`crates/skarn-protocol`:**
   - **[MODIFY] `src/lib.rs`:**
     - Add `SurfaceId::Decisions` and include it in `BOTTOM_VIEWS: [SurfaceId; 3] = [SurfaceId::Problems, SurfaceId::Terminal, SurfaceId::Decisions]`; update `deserialize_bottom_view` to accept `"decisions"`.
     - Add Decision Provider DTOs (`LayaStatusDto`, `LayaProfileDto`, `DecisionProviderStatusDto`, `DecisionProviderConfigPatchDto`, `DecisionTelemetryEntryDto`, `DecisionEvalReportDto`) and extend `SettingsViewDto` / `SettingsPatchDto` with secret-free status flags (`jev_key_configured: bool`, `gemini_key_configured: bool`, `custom_decision_key_configured: bool`).
     - Extend `DecisionTraceDto` with additive optional fields (`candidate_probabilities`, `evidence_items`, `validation_errors`, `estimated_cost_usd`, `latency_ms`) so the full BottomDock Inspector receives complete trace details without leaking secrets or raw source.
     - **Cleanup #2 (`policy_blocked` tool semantics):** Add `#[serde(default)] pub policy_blocked: bool` to `ToolResultDto`.

5. **`crates/skarn-ai` & `apps/skarn-desktop/src-tauri`:**
   - **[NEW] `crates/skarn-ai/src/decision_providers.rs`:** `JevDecisionProvider`, `GeminiDecisionsProvider` (with fail-closed Free-tier ack guard), `CustomDecisionProvider` (`Cloud` locality + HTTPS/loopback guard), and `ReqwestLayaDownloader` implementing `LayaDownloader` via `reqwest` (`rustls-tls`), `DecisionCancelToken`, strict normalization, and secret scrubbing.
   - **[MODIFY] `crates/skarn-ai/src/agent/router.rs` & `tools/mod.rs`:** Mark policy/trust/grant rejections with `policy_blocked = true` instead of treating them like shell exit failures; wire configured `DecisionOrchestrator` provider stack (`Laya` + `Jev` + `Gemini` + `Custom`) respecting `snapshot.local_only` and workspace overrides. Ensure child tool environments (`bash.rs`, `workflows_process.rs`, `terminal.rs`) never receive decision provider keys.
   - **[MODIFY] `apps/skarn-desktop/src-tauri/src/{state.rs,sessions.rs,main.rs}`:** Add Tauri/protocol commands for Decision Provider key management (`SetDecisionProviderKey`, `DeleteDecisionProviderKey`, `TestDecisionProvider`), Laya lifecycle (`ProbeLayaHardware`, `InstallLaya`, `SelfTestLaya`, `RollbackLaya`, `UninstallLaya`), telemetry read (`GetDecisionTelemetry`), and isolated A/B eval (`RunDecisionEval`); relay `policy_blocked` and enriched `DecisionTraceDto` events.

6. **Cleanup #1 (`launch-skarn.bat`):**
   - **[MODIFY] `launch-skarn.bat`:** Fix absolute `CARGO_TARGET_DIR` path joining bug (stop prepending `%CD%\` when `CARGO_TARGET_DIR` is already absolute, strip trailing slashes, normalize forward slashes so `%TARGET_DIR%\release\skarn-desktop.exe` resolves identically for relative and absolute `CARGO_TARGET_DIR`).

---

## C. Card S4-2 Manifest (`Settings -> Decision Providers` & Full `BottomDock` Decision Inspector — Commit 2)

1. **Protocol Mirror (`apps/skarn-desktop/frontend/src/bridge/bridge.ts`):**
   - Mirror `SurfaceId` (`'problems' | 'terminal' | 'decisions'`), `ToolResultDto.policy_blocked`, enriched `DecisionTraceDto`, Decision Provider settings/status DTOs, Laya lifecycle commands, telemetry summary, and A/B eval report types.

2. **`Settings -> Decision Providers` (`apps/skarn-desktop/frontend/src/features/sidebar/SettingsPanelView.tsx` + CSS):**
   - Rendered inside the existing `SettingsDialog` (`Providers` tab, maintaining Craft Constitution rule: Settings lives in modal/page, never a 300px sidebar route).
   - **Laya (Local Default) Card:** Displays `LayaHardwareProbe` summary (CPU, RAM, GPU, free disk), profile selector (`Recommended`, `CPU-only`, `GPU-accelerated`, `Custom model`, `Not now`), state pill (`Ready | Installing | Failed | NotInstalled`), 1-click `Install / Update`, `Self-Test`, `Rollback`, and `Uninstall` buttons.
   - **TypeSafe Jev & Google Gemini Decisions Cards:** Write-only masked API key input + `Save Key` / `Clear Key` (calls OS keyring commands, never displays raw stored key), model/endpoint fields, `Test Connection` button, estimated cost/token usage display, and Gemini **Free vs Paid tier selector + mandatory Free-tier acknowledgment checkbox & disclosure**.
   - **Custom Decision Provider Card:** Optional structured-decision HTTPS/loopback endpoint URL, model ID, auth header mode (`Bearer` / `x-api-key`), masked key input, `Test Connection`.
   - **Routing Order & `local_only` Lock:** Priority order selector for workspace/global provider preference. When `effective_local_only` is `true`, cloud provider dispatch controls display `"Blocked by local-only privacy mode"` status indicator.

3. **Full `BottomDock` Decision Inspector (`apps/skarn-desktop/frontend/src/layout/BottomDock.tsx` + `features/dock/DecisionInspectorPanel.tsx`):**
   - Promotes `Decisions` tab cleanly alongside `Problems | Terminal` in `BOTTOM_TABS` (Process dock region; `ActivityBar` / `PrimarySidebar` remain Project-only).
   - Updates `apps/skarn-desktop/frontend/src/layout/shell-truth-routing.test.tsx` to assert `Problems | Terminal | Decisions` in `BottomDock` while verifying `ActivityBar` remains free of `Problems`/`Decisions`.
   - **Inspector Layout (split view):**
     - Left list: recent turn/tool decision traces with tier/phase/provider pills + filter.
     - Right detail pane: Context summary (scrubbed), `RoutingExplanation` (`selected_tier`, `candidate_tiers`, `hop_count`, `reason_code`, `privacy_blocked_cloud`), selected provider/model, candidate probabilities distribution, evidence trust tags (`verified_fact | untrusted_workspace | inferred`), schema validation / policy verdict / snapshot recheck / verification results (`fsm_path`).
     - **A/B Evaluation Sub-Tab:** Run isolated dataset benchmark across Laya (dev), Jev (fixture/opt-in live), and Gemini (fixture/opt-in live), rendering confusion matrix accuracy, ECE, latency `p50`/`p95`, cost estimate, and Tier-3 reduction without touching production telemetry.

4. **Policy-Blocked `ToolCard` Badge (`apps/skarn-desktop/frontend/src/features/agent/{agent-store.ts,types.ts,components/ToolCard.tsx}`):**
   - Preserve `policyBlocked?: boolean` from `ToolResultDto` (and suppress synthetic `exitCode: 1` when `policy_blocked === true`).
   - Render an explicit `"Blocked"` badge (`data-testid="tool-blocked-badge"`) on policy-rejected `ToolCard` headers instead of `exit 1`.

5. **Craft Constitution Compliance:**
   - All new controls implement the 9 states (`default`, `hover`, `active`, `focus-visible`, `selected`, `disabled`, `loading`, `empty`, `error`), keep `0 / 2 / 4` px radii from `tokens.css`, use zero `transition: all`, zero gradients/glass/`--glow-*`, zero Tailwind/Lucide/Motion runtime additions, and pass `node .agents/skills/skarn-craft-constitution/scripts/css-audit.mjs`.

---

## D. Verification & Security Proof Matrix

| Proof Area | Verification Method / Command | Pass Criteria |
|---|---|---|
| **Jev Wire Contract** | `wiremock` tests in `crates/skarn-ai` (`S4-1`) | Tests `200` (`noul`/`choice`/`score`), `400`, `401`, `413`, `415`, `422`, `429`, `529`, malformed JSON, `NaN`/out-of-range normalization, and `DecisionCancelToken` abort. |
| **Gemini Decisions Wire Contract & Free-Tier Guard** | `wiremock` tests in `crates/skarn-ai` (`S4-1`) | Tests `200` (`noul`/`choice`/`score`, `total_output_tokens == 0`, `$0.10/1M` input cost calculation), `400`/`401`/`429`/`5xx`, `x-goog-api-key` header placement, cancellation, and **0 HTTP calls** when `tier == Free && !free_tier_acknowledged`. |
| **Custom Endpoint Locality & TLS Guard** | Unit + `wiremock` tests in `crates/skarn-ai` (`S4-1`) | Non-loopback `http://` endpoints rejected before dispatch; `https://` and loopback (`127.0.0.1`, `::1`, `localhost`) allowed; `local_only == true` emits **0** HTTP requests. |
| **Secret & Env Hygiene** | Rust unit/proptest + frontend Vitest | `Authorization`, `Bearer *`, `x-goog-api-key`, `AIza*`, `sk-*`, and registered keys never appear in `ProviderError`, `DecisionTraceDto`, `DecisionTelemetrySink`, `settings.json`, child-process env, or UI DOM. |
| **Zero-HTTP `local_only` Proof** | `wiremock` `expect(0)` integration test | With Jev + Gemini + Custom keys configured and `snapshot.local_only == true`, orchestrator emits `blocked_by_local_only` / local-only fallback and `wiremock` receives **0** HTTP requests. |
| **Laya Lifecycle & Verification** | Unit/tempdir tests in `crates/skarn-decision` | Corrupt SHA-256 or invalid Ed25519 signature fails **before** `versions/` activation; rollback restores prior working version; uninstall removes Laya dir cleanly. |
| **License, Hygiene & Craft Audits** | `cargo deny check licenses`, `node .agents/skills/skarn-decision-invariants/scripts/check-decision-hygiene.mjs`, `node .agents/skills/skarn-craft-constitution/scripts/css-audit.mjs` | All three commands exit `0`. |
| **Workspace & UI Test Suites** | `cargo test --workspace` & `npm --prefix apps/skarn-desktop/frontend test -- --run` | All existing + new S4-1/S4-2 tests pass (`shell-truth-routing.test.tsx`, `SettingsPanelView.providers.test.tsx`, `ToolCard.s3.test.tsx`, new Inspector/Blocked tests). |

### Explicitly Unverified External API / Packaging Items (Gated Behind Seams)

1. **TypeSafe Jev (`/v1/systemone`):**
   - `box` primitive request/response JSON structure (not needed for Stage 4 `Binary | Choice | Score` routing, omitted until verified).
   - Whether `score` responses include a `legend` map alongside `score`/`probabilities` (adapter treats `legend` as `Option` and computes probability-weighted score fallback if absent).
   - Exact JSON structure of `400` / `422` validation error bodies and rate-limit response headers (`Retry-After` vs custom headers) — gated behind tolerant raw-body scrubbed error parser + `wiremock` fixtures.
2. **Google Gemini Decisions API (`v1beta/decisions`):**
   - Exact REST JSON structure for multimodal `input` content parts (text string `input` is verified; multimodal parts stay gated behind a future `MultimodalInput` enum until verified against live docs/key).
   - Optional `noul` `criteria` (`true_description` / `false_description`) keys and exact Google RPC `error.details` sub-schema — gated behind `Option` fields and `#[ignore = "needs-live-key"]` live smoke tests.
3. **Laya Local Runtime Packaging:**
   - Official Windows/macOS/Linux release manifest URL, archive format, Ed25519 signing public key, and runtime IPC protocol (HTTP loopback vs stdio JSON-RPC) are not yet published; all are gated behind `LayaRuntimeAdapter` + `DevMockLayaRuntimeAdapter` for Stage 4.
