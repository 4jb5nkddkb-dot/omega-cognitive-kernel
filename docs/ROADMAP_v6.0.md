# Omega Cognitive Kernel — v6.0 Bounded Autonomous Agent Roadmap

> **Status:** **Shipped & Released in `v6.0.0`** (GitHub Releases, crates.io, and PyPI — see [RELEASE_NOTES_v6.0.0.md](releases/RELEASE_NOTES_v6.0.0.md)).
>
> **North Star ([POSITIONING.md](../POSITIONING.md)):**
> `omega-cognitive-kernel` evolves in `v6.0` from a deterministic safety control plane (`v5.0`) into a **two-layer Bounded Autonomous Agent Engine**: preserving the `#![forbid(unsafe_code)]`, `no_std + alloc` safety and anti-drift kernel underneath while delivering long-horizon planning, dynamic replanning, multi-tier reasoning, explicit world state, hybrid memory/skill generalization, and active tool orchestration on top — without turning into an IDE or heavy chat app.

---

## 1. Locked-In `v6.0` Architecture Decisions

Three structural decisions anchor the `v6.0` major release line:

1. **Cargo Workspace Architecture (`omega-cognitive-core` / `omega-cognitive-agent` / `omega-cognitive-cli` + Root Facade)**
   - Convert the repository into a **Cargo Workspace** separating:
     - `crates/omega-core` (published crate `omega-cognitive-core`, lib `omega_core`): `#![forbid(unsafe_code)]`, `no_std + alloc`, WASM-portable deterministic core (contracts `V6ContractManifest` / `AutonomyLevel`, safety/crypto/`TokenBook`, `EntropyWatchdog`).
     - `crates/omega-agent` (published crate `omega-cognitive-agent`, lib `omega_agent`): `std` autonomous agent runtime (`AutonomyPolicy` + signed `AutonomyLease`, `PlanGraph` / `PlanFileStore` / `PlanExecutor`, `ReasoningRouter`, `WorldState` / `StateDelta` / `CompositePerception`, `HybridMemoryStore` + `ParameterizedSkill`, `ToolRegistry` / `ToolPipeline` / `SkillSynthesizer`, `CollabHub` / `CollabServer`, and `GitRepoHandler`).
     - `crates/omega-cli` (published crate `omega-cognitive-cli`, lib `omega_cli`, binary `omega-agent`): standalone `v6.0` agent CLI (`contract`, `autonomy-check`, `plan-validate`, `fix-repo`, `world-inspect`, `memory-consolidate`, `top`, `collab-serve`).
   - Retain the root `omega-cognitive-kernel` package (shipping `omega-kernel`, `omega-audit-panel`, and optional `omega-dashboard`) as the **compatibility facade crate** re-exporting the public Rust API so crates.io consumers, `bindings/python` (`path = "../../"`), and `portable/no_std_probe` remain unbroken.

2. **Default Autonomy Level: `L2 BoundedReversible`**
   - Replace the binary "all `Shadow` vs. all `Active`" toggle with a 5-level **Autonomy Ladder (`L0–L4`)**, defaulting out of the box to **`L2 BoundedReversible`**:
     - `Read` + `ClickSafe` actions + **checkpoint-backed reversible writes** (e.g., edits on a git branch or checkpointed files and local test/lint runs) execute autonomously with bounded local self-correction and automatic checkpoint rollback on failure.
     - `Destructive` / irreversible operations (`git push`, force deletes, credential/network escapes, out-of-scope host mutations) remain **fail-closed** behind single-use HITL approval tokens (`ApprovalStore` + `TokenBook` + `PlanNodeStatus::Approved`) and `KillSwitch`.
   - Operators needing stricter posture can still downgrade explicitly to `L0 Observe` (`Keep`) or `L1 Suggest` (`Shadow`); long-running unattended execution uses signed, time- and budget-bounded **`AutonomyLease`** (`L3 ScopedAutonomous`), while `L4 SandboxUnattended` is restricted strictly to hard-isolated containers with zero host credentials.

3. **North Star Benchmark: Autonomous Code Repository Bug-Fixing**
   - Phases 1–3 are validated against a real-world **code repository bug-fixing & maintenance loop** (`GitRepoHandler` + `PlanExecutor` + `omega-agent fix-repo`):
     1. Reproduce a failing test (`cargo test` / `pytest`) and record initial repo `WorldState`.
     2. Decompose the fix into a durable `PlanGraph` with explicit postconditions.
     3. Apply checkpointed, reversible edits on an isolated git branch / working copy with exact byte-level + Git `HEAD` checkpoints.
     4. Verify with real test & linter runs; on failure or `NotShan` / `EntropyWatchdog` drift, roll back to the node checkpoint (including transitive LIFO rollback) and trigger a bounded local `PlanPatch` replan.
     5. Confirm all checks pass and **halt fail-closed for HITL approval** before `git push` or destructive git operations.

---

## 2. Seven-Dimension Gap & `v6.0` Delivery Matrix

| Dimension | `v5.0.5` Baseline | `v6.0` Strategic Decision | Shipped `v6.0.0` Deliverables |
| --- | --- | --- | --- |
| **1. High-Level Planning** | Flat single-task step loop in `TaskRunner` (orphan `goals/` & `planning/` removed in `v5.0`) | **Core P0 (Shipped)** | Durable `GoalSpec` → `PlanGraph` DAG (`depends_on`, `expected_postcondition`, `rollback_checkpoint_id`, `max_replans`) + atomic `PlanFileStore` + Verifier-gated local `PlanPatch` replanning in `PlanExecutor` |
| **2. Open-Domain Reasoning** | External `OpenAiCompatibleProvider` / Ollama; kernel does no NLU/NLG | **Stay model-agnostic; upgrade orchestration (P0, Shipped)** | Multi-tier `ReasoningRouter` (`Fast` / `Planner` / `Verifier`) + strict JSON Schema validation & bounded repair retries + per-`(role, backend)` half-open circuit breakers & failover + `ModelProviderReasoningAdapter` |
| **3. Long-Term Memory & Learning** | `SqliteMemoryStore` (FTS5) + `InMemoryVectorIndex` + fixed `AlayaMacroStore` + `RuleEffect` | **Core P1 (Shipped; no black-box weight mutation)** | `HybridMemoryStore` (BM25 + signed feature-hashed dense vector RRF with Unicode/CJK tokenization), SHA-256 tamper-sealed & revocable `ParameterizedSkill` (Alaya v6) distillation, `NegativeConstraint` failure-lesson injection, and `ConsolidationJob` |
| **4. Autonomy** | Fail-closed, default `Keep/Shadow`, halts on risk | **Core P0 (Shipped)** | `AutonomyLevel (L0–L4)` defaulting to **`L2 BoundedReversible`** + HMAC-SHA256 signed `AutonomyLease` (scope, TTL, step/cost budget caps, automatic downgrade to `L1` on drift/violation) |
| **5. Tool Orchestration** | `McpToolAggregator` + `mcp-proxy` acting mainly as passive governance gateway | **Core P1 (Shipped)** | Semantic `ToolRegistry` (Top-K tool injection), deterministic `ToolPipeline` (no LLM round-trip for chained read/transform steps), and fail-closed `SkillSynthesizer` (Verifier-first + ASCII token static audit + isolated `0o700` unit-test gate) |
| **6. Multimodal & World Model** | Discrete `Observation`, `ScreenAnchor`, `FileWatch`, `Cron`, `Webhook` | **Core P1 (Shipped)** | Explicit incremental `WorldState` + `StateDelta` (`predicted` vs `observed`) + `RepoPerceptionAdapter` / `MultimodalSummaryAdapter` / `CompositePerception` separating `SensorDegraded`, `EnvironmentTampered`, and `ModelMismatch` |
| **7. Interaction Interface** | Intentionally no IDE / chat app (`mcp-view` + `sandbox console` only) | **Keep non-UI red line; ship protocol (P2, Shipped)** | Authenticated HTTP + SSE collaboration protocol (`CollabHub` / `CollabServer` `/api/v6/*`, `omega-agent collab-serve`) + `PlanGraph` DAG view in `omega-agent top` + Python `AgentRuntimeV6` |

---

## 3. Layered Dual-Core Architecture

```text
External Collaboration Surface (Protocol-First, No Heavy Chat/IDE UI)
  CLI / TUI (`omega-agent top`) · Authenticated HTTP+SSE (`omega-agent collab-serve`) · Python `AgentRuntimeV6` · MCP Clients
        │
        ▼
Layer 2: Autonomous Agent Engine (`crates/omega-agent` / `omega-cognitive-agent`, `std`)
  ├── PlanGraph Engine       (GoalSpec -> DAG scheduling -> atomic PlanFileStore -> LIFO rollback -> PlanPatch)
  ├── WorldState & Diff      (Repo/Multimodal CompositePerception -> StateDelta -> drift attribution)
  ├── ReasoningRouter        (Fast / Planner / Verifier -> JSON Schema repair -> circuit-breaker failover)
  ├── ToolOrchestrator       (Semantic ToolRegistry -> ToolPipeline -> fail-closed SkillSynthesizer)
  └── Memory & Alaya v6      (HybridMemoryStore BM25+vector RRF -> SHA-256 ParameterizedSkill -> NegativeConstraint)
        │
        ▼
Layer 1: Deterministic Safety & Cognitive Kernel (`crates/omega-core` / `omega-cognitive-core`, `no_std + alloc`)
  ├── AutonomyLadder (L0-L4, default L2) + signed AutonomyLease
  ├── DualBrainRouter + AttributionTracker (Shan / NotShan / ShanAgain + EntropyWatchdog)
  ├── Fail-Closed Guardrails (Policy v6 · TokenBook · KillSwitch · Docker Sandbox)
  └── Akashic Hash-Chained Audit Ledger · Vault v3 · Checkpoint / Rollback
```

---

## 4. Five-Phase Execution Plan (All Completed in `v6.0.0`)

| Phase | Status & PRs | Key Deliverables | Verification Gate |
| --- | --- | --- | --- |
| **Phase 0: Contracts & Workspace Refactor** | **Done** (`#534`, `#535`) | Published `ROADMAP_v6.0.md` & [CONTRACTS_v6.0.md](CONTRACTS_v6.0.md); froze `V6ContractManifest` & `AutonomyLevel` (default `L2BoundedReversible`); converted repo to Cargo Workspace (`omega-cognitive-core`, `omega-cognitive-agent`, `omega-cognitive-cli`, root facade); split oversized files (`ha/lease/`, `persist/`, `cli/sandbox/mcp/`) | Full CI matrix green (MSRV Rust `1.89`, `no_std + alloc`, `portable/no_std_probe`, `wasm32`, Python `3.10–3.15`, `cargo-deny`) |
| **Phase 1: Planning, Autonomy & Repo-Fix Loop** | **Done** (`#536`) | Implemented `GoalSpec`, `PlanGraph`, `PlanNode`, `PlanPatch`, atomic `PlanFileStore`, `AutonomyPolicy` (default `L2`) + signed `AutonomyLease`, `ReasoningRouter` (`Fast`/`Planner`/`Verifier` + schema repair + failover), `ModelProviderReasoningAdapter`, `GitRepoHandler`, and `PlanExecutor` | Real temporary Git repo integration tests: reproduce failure, decompose plan, apply checkpointed reversible patch, roll back & locally replan on failure, pass tests, and halt fail-closed before `git push` |
| **Phase 2: Explicit World Model & Multimodal Perception** | **Done** (`#537`) | Implemented `WorldState`, `StatePredicate`, `StateDelta`, `RepoPerceptionAdapter`, `MultimodalSummaryAdapter`, and `CompositePerception` feeding `AttributionTracker` and replanner | External workspace/environment mutations mid-run are detected via `StateDelta` (`EnvironmentTampered` vs `SensorDegraded` vs `ModelMismatch`) and drive bounded replanning |
| **Phase 3: Hybrid Memory, Alaya v6 Skills & Tool Orchestration** | **Done** (`#538`) | Implemented `HybridMemoryStore` (BM25 + signed-hash dense vector RRF + Unicode/CJK tokenization), SHA-256 tamper-sealed & revocable `ParameterizedSkill` (Alaya v6), `NegativeConstraint` injection, `ConsolidationJob`, semantic `ToolRegistry`, `ToolPipeline`, and fail-closed `SkillSynthesizer` | Paired memory/skill tests verify hit-rate, tamper detection, instant revocation, and 100% static-audit + isolated unit-test gating for synthesized tools |
| **Phase 4: Collaboration Protocol, Python SDK & Hardening** | **Done** (`#539`, `#540`, `#541`, `#542`–`#544`) | Shipped authenticated HTTP+SSE `CollabHub`/`CollabServer`, `omega-agent` CLI (`top`, `collab-serve`, etc.), Python `AgentRuntimeV6` + `v6_contract_manifest()`, closed all 22 P0/P1 adversarial audit findings, and published `v6.0.0` across GitHub Releases, crates.io (4 crates), and PyPI (18 wheels + reproducible sdist) | Dedicated P0/P1 security regression suites, CLI smoke tests, Python `pytest` + `mypy`, zero broken `rustdoc` links, and 3-channel release verification |

---

## 5. Non-Negotiable `v6.0` Guardrails

1. **Zero Orphan Modules (3-Question Admission Gate):** Learning from `v5.0`'s deletion of 1,125 lines of unwired modules ([ROADMAP_v5.0.md](ROADMAP_v5.0.md)), every `v6.0` module wires directly into active execution paths (`PlanExecutor`, `omega-agent`, `omega-kernel`, Python `AgentRuntimeV6`) with end-to-end verification.
2. **Safety Invariants Never Regress:** `#![forbid(unsafe_code)]`, `no_std + alloc` core (`omega-cognitive-core`), Rust `1.89` MSRV, WASM portability, zero production `unwrap()`/`expect()`, and fail-closed `Destructive` / `KillSwitch` enforcement remain CI-gated on every PR.
3. **Evidence Before Claims:** Every autonomy, replanning, and skill-generalization improvement must be backed by reproducible offline + live benchmark artifacts distinguishing modeled vs. live runs.
4. **Backward Compatibility:** `V5ContractManifest` ([CONTRACTS_v5.0.md](CONTRACTS_v5.0.md)), `Vault v3`, snapshot schema v7 forward migration, `mcp-proxy`, `AdaptiveGuard`, and existing Python SDK classes remain supported across the `v6.0` transition.
