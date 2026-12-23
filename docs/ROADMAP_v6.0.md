# Omega Cognitive Kernel — v6.0 Bounded Autonomous Agent Roadmap

> **North Star ([POSITIONING.md](../POSITIONING.md)):**
> `omega-cognitive-kernel` evolves in `v6.0` from a deterministic safety control plane (`v5.0`) into a **two-layer Bounded Autonomous Agent Engine**: preserving the `#![forbid(unsafe_code)]`, `no_std + alloc` safety and anti-drift kernel underneath while delivering long-horizon planning, dynamic replanning, multi-tier reasoning, explicit world state, hybrid memory/skill generalization, and active tool orchestration on top — without turning into an IDE or heavy chat app.

---

## 1. Locked-In `v6.0` Architecture Decisions

Three structural decisions anchor the `v6.0` major release line:

1. **Cargo Workspace Architecture (`omega-core` / `omega-agent` / `omega-cli` + Root Facade)**
   - Convert the repository into a **Cargo Workspace** separating:
     - `crates/omega-core`: `#![forbid(unsafe_code)]`, `no_std + alloc`, WASM-portable deterministic core (types, safety/crypto/`TokenBook`, contracts, `AdaptiveGuard` state machine, `DualBrainRouter`, L0/L1/L2, `EntropyWatchdog`).
     - `crates/omega-agent`: `std` autonomous agent runtime (`PlanGraph`, `AutonomyLevel` + `AutonomyLease`, `ReasoningRouter`, `WorldState`, hybrid `MemoryStore` + `ParameterizedSkill`, `ToolOrchestrator`, `TaskRunner`, `Vault v3`, `persist`, `ha/lease`).
     - `crates/omega-cli`: primary `omega-kernel` binary (daemon, MCP proxy, Docker sandbox fleet/console, collaboration SSE endpoints, TUI `top`).
   - Retain the root `omega-cognitive-kernel` package as the **compatibility facade crate** re-exporting the public Rust API so crates.io consumers, `bindings/python` (`path = "../../"`), and `portable/no_std_probe` remain unbroken.

2. **Default Autonomy Level: `L2 BoundedReversible`**
   - Replace the binary "all `Shadow` vs. all `Active`" toggle with a 5-level **Autonomy Ladder (`L0–L4`)**, defaulting out of the box to **`L2 BoundedReversible`**:
     - `Read` + `ClickSafe` actions + **checkpoint-backed reversible writes** (e.g., edits on a git branch or checkpointed files and local test/lint runs) execute autonomously with bounded local self-correction and automatic checkpoint rollback on failure.
     - `Destructive` / irreversible operations (`git push`, force deletes, credential/network escapes, out-of-scope host mutations) remain **fail-closed** behind single-use HITL approval tokens (`ApprovalStore` + `TokenBook`) and `KillSwitch`.
   - Operators needing stricter posture can still downgrade explicitly to `L0 Observe` (`Keep`) or `L1 Suggest` (`Shadow`); long-running unattended execution uses signed, time- and budget-bounded **`AutonomyLease`** (`L3 ScopedAutonomous`), while `L4 SandboxUnattended` is restricted strictly to hard-isolated containers with zero host credentials.

3. **North Star Benchmark: Autonomous Code Repository Bug-Fixing**
   - Phases 1–3 are validated against a real-world **code repository bug-fixing & maintenance benchmark** (both deterministic offline git-repo fixtures and live LLM/Ollama runs):
     1. Reproduce a failing test (`cargo test` / `pytest`) and record initial repo `WorldState`.
     2. Decompose the fix into a durable `PlanGraph` with explicit postconditions.
     3. Apply checkpointed, reversible edits on an isolated git branch / working copy.
     4. Verify with real test & linter runs; on failure or `NotShan` / `EntropyWatchdog` drift, roll back to the node checkpoint and trigger a bounded local `PlanPatch` replan.
     5. Confirm all checks pass and **halt fail-closed for HITL approval** before `git push` or destructive git operations.

---

## 2. Seven-Dimension Gap & `v6.0` Delivery Matrix

| Dimension | `v5.0.4` Baseline | `v6.0` Strategic Decision | Core Deliverables |
| --- | --- | --- | --- |
| **1. High-Level Planning** | Flat single-task step loop in `TaskRunner` (orphan `goals/` & `planning/` removed in `v5.0`) | **Core P0** | Durable `GoalSpec` → `PlanGraph` DAG (`depends_on`, `expected_postcondition`, `rollback_checkpoint_id`, `max_replans`) + local `PlanPatch` replanning wired into `TaskRunner` & `SqliteTaskQueue` |
| **2. Open-Domain Reasoning** | External `OpenAiCompatibleProvider` / Ollama; kernel does no NLU/NLG | **Stay model-agnostic; upgrade orchestration (P0)** | Multi-tier `ReasoningRouter` (`Fast` / `Planner` / `Verifier`) + strict JSON Schema validation & bounded repair retries + `AdaptiveGuard`-backed failover & cost ledger |
| **3. Long-Term Memory & Learning** | `SqliteMemoryStore` (FTS5) + `InMemoryVectorIndex` + fixed `AlayaMacroStore` + `RuleEffect` | **Core P1 (no black-box weight mutation)** | Persistent SQLite vector + FTS5 RRF hybrid search, `ParameterizedSkill` (Alaya v6) distillation with TTL/revocation, `NegativeConstraint` failure-lesson injection, and offline `ConsolidationJob` |
| **4. Autonomy** | Fail-closed, default `Keep/Shadow`, halts on risk | **Core P0** | `AutonomyLevel (L0–L4)` defaulting to **`L2 BoundedReversible`** + HMAC-signed `AutonomyLease` (directory/branch scope, TTL, budget cap, automatic downgrade to `L1` on drift/violation) |
| **5. Tool Orchestration** | `McpToolAggregator` + `mcp-proxy` acting mainly as passive governance gateway | **Core P1** | Semantic `ToolRegistry` (top-K tool injection), deterministic `ToolPipeline` (no LLM round-trip for chained read/transform steps), and sandbox-verified skill synthesis (`omega-sandbox` + static audit + unit test gate) |
| **6. Multimodal & World Model** | Discrete `Observation`, `ScreenAnchor`, `FileWatch`, `Cron`, `Webhook` | **Core P1** | Explicit incremental `WorldState` + `StateDelta` (`predicted` vs `observed`) + `PerceptionAdapter` (git/test/compiler state + browser DOM/vision summary) feeding `AttributionTracker` and replanner |
| **7. Interaction Interface** | Intentionally no IDE / chat app (`mcp-view` + `sandbox console` only) | **Keep non-UI red line; ship protocol (P2)** | Authenticated HTTP + SSE collaboration protocol (`submit_goal`, `pause_plan`, `inject_guidance`, HITL approve/deny, kill switch) + `PlanGraph` DAG view in `omega-kernel top` |

---

## 3. Layered Dual-Core Architecture

```text
External Collaboration Surface (Protocol-First, No Heavy Chat/IDE UI)
  CLI / TUI (`omega-kernel top`) · Mobile HITL Console · Authenticated SSE/HTTP & MCP Clients
        │
        ▼
Layer 2: Autonomous Agent Engine (`crates/omega-agent`, `std`)
  ├── PlanGraph Engine       (GoalSpec -> DAG scheduling -> checkpoint rollback -> PlanPatch)
  ├── WorldState & Diff      (Repo/test/DOM/vision PerceptionAdapter -> StateDelta)
  ├── ReasoningRouter        (Fast / Planner / Verifier -> JSON Schema repair -> failover)
  ├── ToolOrchestrator       (Semantic ToolRegistry -> ToolPipeline -> sandbox skill synthesis)
  └── Memory & Alaya v6      (SQLite vector+FTS5 RRF -> ParameterizedSkill -> NegativeConstraint)
        │
        ▼
Layer 1: Deterministic Safety & Cognitive Kernel (`crates/omega-core`, `no_std + alloc`)
  ├── AutonomyLadder (L0-L4, default L2) + signed AutonomyLease
  ├── DualBrainRouter + AttributionTracker (Shan / NotShan / ShanAgain + EntropyWatchdog)
  ├── Fail-Closed Guardrails (Policy v6 · TokenBook · KillSwitch · Docker Sandbox)
  └── Akashic Hash-Chained Audit Ledger · Vault v3 · Checkpoint / Rollback
```

---

## 4. Five-Phase Execution Plan

| Phase | Target Milestone | Key Deliverables | Mandatory Real-World Exit Gate |
| --- | --- | --- | --- |
| **Phase 0: Contracts & Workspace Refactor** | `v6.0.0-alpha.1` | Publish `ROADMAP_v6.0.md` & [CONTRACTS_v6.0.md](CONTRACTS_v6.0.md); freeze `V6ContractManifest` & `AutonomyLevel` (default `L2BoundedReversible`); convert repo to Cargo Workspace (`omega-core`, `omega-agent`, `omega-cli`, root facade); split oversized files (`ha/lease.rs`, `persist.rs`, `cli/sandbox/mcp.rs`) | Full CI matrix green (MSRV Rust `1.89`, `no_std + alloc`, `portable/no_std_probe`, `wasm32`, Python `3.10–3.15`, `cargo-deny`, 558+ existing tests passing with zero API regressions) |
| **Phase 1: Planning, Autonomy & Repo-Fix Loop** | `v6.0.0-alpha.2` | Implement `GoalSpec`, `PlanGraph`, `PlanNode`, `PlanPatch`, SQLite plan persistence, `AutonomyPolicy` (default `L2`) + signed `AutonomyLease`, `ReasoningRouter` (`Fast`/`Planner`/`Verifier` + schema enforcement + failover); wire into `TaskRunner` and `omega-kernel daemon` | **North Star Repo-Fix Benchmark v1**: real temporary git repositories with failing Rust/Python tests — agent reproduces failure, decomposes plan, applies checkpointed reversible patch, recovers from injected test failure via rollback + local replan, passes tests, and stops fail-closed before `git push` |
| **Phase 2: Explicit World Model & Multimodal Perception** | `v6.0.0-beta.1` | Implement `WorldState`, `StatePredicate`, `StateDelta`, and `PerceptionAdapter` (Git/Cargo/pytest compiler+test adapter first, then Playwright/DOM + vision summary); connect `StateDelta` directly to `AttributionTracker` and replanner | External workspace/environment mutations mid-run (e.g., concurrent file edit or changed test output) are detected via `StateDelta` and drive accurate local replanning without blind retry loops |
| **Phase 3: Hybrid Memory, Alaya v6 Skills & Tool Orchestration** | `v6.0.0-beta.2` | Persistent SQLite vector + FTS5 RRF hybrid search, `ParameterizedSkill` (Alaya v6) distillation/TTL/revocation, `NegativeConstraint` injection, offline `ConsolidationJob`, semantic `ToolRegistry`, `ToolPipeline`, and `omega-sandbox`-verified skill synthesis | Cold-start vs. warm-memory paired repo-fix benchmark shows reproducible reduction in slow-planner escalations and repeated errors; synthesized tools pass 100% of sandbox static audits and unit-test gates |
| **Phase 4: Collaboration Protocol, Python SDK & Chaos Soak** | `v6.0.0` | Authenticated SSE/HTTP collaboration endpoints, `omega-kernel top` `PlanGraph` DAG TUI, Python `AgentRuntimeV6` bindings, and 24-hour chaos soak tests (SIGKILL crash recovery, clock skew, upstream 429/5xx, prompt/path/batch injection) | 24h unattended bounded run with zero memory leaks, zero safety-boundary bypasses, verified Akashic hash chain, and clean crates.io + PyPI + Docker release |

---

## 5. Non-Negotiable `v6.0` Guardrails

1. **Zero Orphan Modules (3-Question Admission Gate):** Learning from `v5.0`'s deletion of 1,125 lines of unwired modules ([ROADMAP_v5.0.md](ROADMAP_v5.0.md)), every `v6.0` module must wire directly into active execution paths (`TaskRunner`, `DualBrainRunner`, `omega-kernel daemon`) and ship with real-world end-to-end verification.
2. **Safety Invariants Never Regress:** `#![forbid(unsafe_code)]`, `no_std + alloc` core (`omega-core`), Rust `1.89` MSRV, WASM portability, zero production `unwrap()`/`expect()`, and fail-closed `Destructive` / `KillSwitch` enforcement remain CI-gated on every PR.
3. **Evidence Before Claims:** Every autonomy, replanning, and skill-generalization improvement must be backed by reproducible offline + live benchmark artifacts distinguishing modeled vs. live runs.
4. **Backward Compatibility:** `V5ContractManifest` ([CONTRACTS_v5.0.md](CONTRACTS_v5.0.md)), `Vault v3`, snapshot schema v7 forward migration, `mcp-proxy`, `AdaptiveGuard`, and existing Python SDK classes remain supported across the `v6.0` transition.
