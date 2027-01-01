# Omega Cognitive Kernel — Positioning & Scope Baseline

> **One-Sentence North Star (`v10.0.0`):**
> **`omega-cognitive-kernel` is a two-layer Bounded Autonomous Agent Engine built on a deterministic safety kernel** — combining a fail-closed, `#![forbid(unsafe_code)]`, `no_std + alloc` governance core (`v5` heritage) with long-horizon `PlanGraph` execution, default `L2 BoundedReversible` autonomy, explicit `WorldState`, and hybrid skill memory, while still refusing to become an IDE or heavy chat app.

---

## 1. What We Build (The 4 Core Pillars in `v6.0`)

Every feature merged into `main` must directly strengthen at least one of these pillars:

1. **Fail-Closed Safety Gates & Graded Autonomy (`L0–L4`, default `L2 BoundedReversible`)**
   - MCP policy proxy, multi-tenant auth/rate limits, four-tier risk matrix (`Read / ClickSafe / Input / Destructive`), checkpointed reversible autonomy at `L2`, HMAC-signed `AutonomyLease` at `L3`, single-use HITL approval tokens for destructive actions, URL/domain/CLI allowlists, and file-based emergency kill switches.
2. **Long-Horizon Planning, World State & Anti-Drift Control**
   - Durable `PlanGraph` decomposition with explicit postconditions and bounded local `PlanPatch` replanning, incremental `WorldState` / `StateDelta` perception, `Shan -> NotShan -> ShanAgain` state machine with hysteresis, `EntropyWatchdog`, and multi-tier `ReasoningRouter` (`Fast` / `Planner` / `Verifier`).
3. **Auditable Experience Generalization & Active Tool Orchestration**
   - `HybridMemoryStore` (BM25 + signed feature-hashed dense vector RRF), durable SHA-256 tamper-sealed & revocable `ParameterizedSkill` (Alaya v6) macros, `NegativeConstraint` failure-lesson injection, semantic `ToolRegistry`, deterministic `ToolPipeline`, and fail-closed sandbox skill synthesis (`SkillSynthesizer`) — without black-box online weight mutation.
4. **Tamper-Evident Audit & Portable Workspace Core**
   - Append-only hash-chained audit ledger (Akashic), encrypted local persistence (`Vault v3` / `XChaCha20-Poly1305`), `#![forbid(unsafe_code)]`, and Cargo Workspace separation (`omega-cognitive-core` `no_std + alloc` / WASM + `omega-cognitive-agent` + `omega-cognitive-cli` shipping `omega-agent` + root `omega-cognitive-kernel` facade + Python SDK).

---

## 2. Explicit Non-Goals (Red Lines)

To prevent scope creep (and avoid accidentally building "Omega OS"):

1. **No Front-Line Carry Apps:** Do not build IDE extensions, heavy chat GUIs, or multi-agent Kanban boards. Expose standard authenticated HTTP/SSE/MCP collaboration protocols so external clients, terminals, and front-line agents (Cline, Claude Code, Cursor) integrate cleanly.
2. **No Tool Marketplace Sprawl:** Do not build dozens of generic business/SaaS tool connectors. Omega orchestrates, gates, audits, and safely synthesizes tools inside sandboxes — it does not replace the MCP tool ecosystem.
3. **No Orphan Conceptual Modules:** Do not merge theoretical formulas or standalone abstractions into the workspace without a real downstream caller and an end-to-end execution path.

---

## 3. The 3-Question Admission Gate

Before starting any new feature branch or PR, answer these 3 questions. **If fewer than 2 answers are "Yes", park the idea in [`docs/BACKLOG_IDEAS.md`](docs/BACKLOG_IDEAS.md) instead of writing code:**

1. **Bounded Agent Value:** Does this directly improve long-horizon autonomous task completion, prevent runaway actions/drift loops, reduce inference cost, or produce tamper-evident audit proof?
2. **Real-World Verification:** Can it be verified against a real external target (real git repository + test suite, real MCP client, real local Ollama/LLM, real Docker sandbox/browser) within one week — not just an in-memory mock?
3. **Active Wiring:** Does it connect cleanly into an existing active entrypoint (`TaskRunner`, `omega-kernel daemon`, `DualBrainRunner`, or MCP proxy) rather than adding an unused island?

---

## 4. Current Active Tracks (`v6.0`)

- **Track A — 3-Minute Safety Proxy for Coding Agents (`v5` Heritage):** Keep dropping Omega in front of Cline / Claude Code / Cursor effortless (policy rules, high-risk approval gates, kill switch, and verifiable audit reports).
- **Track B — Hardened Live Dual-Brain Browser & Sandbox Loop:** Maintain real-hardware multi-step browser and Docker engineering sandbox execution (`Playwright/CDP`, OpenSCAD/SolveSpace/KiCad, Tailscale HITL console).
- **Track C — Autonomous Code Repository Bug-Fixing (`v6.0` North Star Benchmark):** End-to-end autonomous bug reproduction, `PlanGraph` decomposition, checkpointed reversible patching at `L2 BoundedReversible`, test/clippy verification, local replanning on failure, and fail-closed HITL pause before `git push` or destructive git operations (see [`docs/ROADMAP_v6.0.md`](docs/ROADMAP_v6.0.md)).

---

## 5. Idea Freezer Policy

Great ideas outside the active tracks are **never discarded** — they are logged in 3 lines inside [`docs/BACKLOG_IDEAS.md`](docs/BACKLOG_IDEAS.md) and only reconsidered during milestone planning after a release ships.
