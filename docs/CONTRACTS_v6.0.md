# Omega Cognitive Kernel — Frozen v6.0 Contracts

This specification defines the compatibility contracts for the `v6.x` Bounded Autonomous Agent series, exposed programmatically via `omega_cognitive_kernel::contracts::V6ContractManifest::current()` (Rust, `no_std + alloc`) and `omega_cognitive_kernel_python.v6_contract_manifest()` (Python SDK).

`V6ContractManifest` builds directly on top of — and remains co-deployed with — [CONTRACTS_v5.0.md](CONTRACTS_v5.0.md) (`V5ContractManifest`). All `v5` safety, policy, Akashic audit, and portability guarantees stay intact.

---

## Contract 1 — Autonomy Ladder & Lease v6 (`autonomy_contract_version = 6`)

Replaces all-or-nothing execution toggles with an explicit 5-level autonomy contract (`omega_cognitive_kernel::contracts::AutonomyLevel`), serialized in `snake_case`:

| Level | Variant | Reversible Writes | Lease Required | Hard Sandbox Only | Destructive Actions |
| --- | --- | --- | --- | --- | --- |
| **L0** | `l0_observe` | No (observe & plan only) | No | No | Fail-closed (blocked) |
| **L1** | `l1_suggest` | No (shadow / require HITL) | No | No | Fail-closed (HITL token) |
| **L2 (Default)** | `l2_bounded_reversible` | **Yes** (checkpointed + bounded local self-correction) | No | No | **Fail-closed (HITL token + KillSwitch)** |
| **L3** | `l3_scoped_autonomous` | Yes (within signed `AutonomyLease` scope/TTL/budget) | **Yes** | No | **Fail-closed (HITL token + KillSwitch)** |
| **L4** | `l4_sandbox_unattended` | Yes (inside zero-credential isolated container only) | **Yes** | **Yes** | **Fail-closed outside sandbox** |

- **Default Posture (`default_autonomy_level = l2_bounded_reversible`):** `Read`, `ClickSafe`, and checkpoint-backed reversible writes (such as local git-branch file edits and test runs) execute autonomously with bounded self-correction and rollback.
- **Unconditional Destructive Wall (`allows_destructive_without_hitl() == false`):** No autonomy level — including `L3` and `L4` — may bypass single-use HITL approval tokens (`ApprovalStore` + `TokenBook`) or `KillSwitch` for destructive or irreversible host/external actions (`git push`, destructive deletes, credential/network escapes).
- **Automatic Downgrade:** Lease expiration, budget exhaustion, consecutive drift (`NotShan` / `EntropyWatchdog`), or `PositiveCharter` violation automatically downgrades active execution back to `L1Suggest`.

---

## Contract 2 — PlanGraph & Dynamic Replanning v6 (`plan_graph_contract_version = 1`)

- **Durable DAG Representation:** Every multi-step goal decomposes into a persisted `PlanGraph` of `PlanNode` entries carrying `node_id`, `depends_on`, `intent`, `expected_postcondition`, `risk_tier`, `rollback_checkpoint_id`, and `max_replans`.
- **Fail-Closed Replanning Loop:** When postcondition verification fails, `AttributionTracker` enters `NotShan`, or `EntropyWatchdog` triggers a dead-loop alert:
  1. Dependent downstream nodes freeze fail-closed.
  2. Reversible write nodes roll back to `rollback_checkpoint_id`.
  3. The planner emits a bounded local `PlanPatch` (capped by `max_replans` and `StepBudget`).

---

## Contract 3 — Multi-Tier Reasoning & Tool Orchestration v6 (`reasoning_router_version = 1`, `tool_orchestrator_version = 1`)

- **Model-Agnostic Tiered Routing:** `ReasoningRouter` separates `Fast`, `Planner`, and `Verifier` roles so verification never relies on uncorroborated self-scoring by the same unchecked execution step.
- **Schema Enforcement & Failover:** Planner outputs and tool arguments undergo JSON Schema validation with bounded repair retries (`<= 2`), failing closed if still invalid; upstream 429/5xx failures route through `AdaptiveGuard`-backed failover.
- **Active Tool Orchestration:** `ToolRegistry` provides top-K semantic tool selection, `ToolPipeline` executes deterministic read/transform chains without redundant LLM round-trips, and `SkillSynthesizer` enforces Verifier-first review, ASCII token-based static auditing, and isolated `0o700` unit-test execution before registration.

---

## Contract 4 — WorldState, Hybrid Memory & Alaya v6 Skills (`world_state_contract_version = 1`, `skill_schema_version = 1`)

- **Explicit Incremental `WorldState`:** Unifies repository/compiler/test state, filesystem snapshots, process/container status, and multimodal summaries with timestamps, confidence, and source anchor hashes.
- **Structured `StateDelta`:** Every `PlanNode` compares expected vs. observed state deltas, separating `SensorDegraded`, `EnvironmentTampered`, and `ModelMismatch` for `AttributionTracker` and the replanner.
- **Hybrid Memory & `ParameterizedSkill` (Alaya v6):** `HybridMemoryStore` combines BM25 lexical search (with Unicode/CJK tokenization) and signed feature-hashed dense vector search via Reciprocal Rank Fusion (RRF), distills verified `ShanAgain` trajectories into SHA-256 tamper-sealed, instantly revocable, TTL-bounded skills, and injects `NegativeConstraint` lessons from past failures and HITL denials into future planning prompts.

---

## Contract 5 — Workspace Core Surface & v5 Heritage (`workspace_layout_version = 1`)

- **Cargo Workspace Split:** `crates/omega-core` (published crate `omega-cognitive-core`, lib `omega_core`, `no_std + alloc`), `crates/omega-agent` (published crate `omega-cognitive-agent`, lib `omega_agent`, `std`), `crates/omega-cli` (published crate `omega-cognitive-cli`, lib `omega_cli`, binary `omega-agent`), and the root `omega-cognitive-kernel` facade crate (shipping `omega-kernel`, `omega-audit-panel`, optional `omega-dashboard`, and preserving downstream Rust, Python `PyO3`, and `portable/no_std_probe` compatibility).
- **Inherited v5 Contracts:** Preserves `policy_version = 5`, `akashic_ledger_version = 5`, `core_surface_version = 5`, `weights_payload_version = 2`, and `snapshot_schema_version = 7`.
- **Portability & Safety Invariants:** `#![forbid(unsafe_code)]`, `no_std + alloc`, `wasm32`, Rust `1.89` MSRV, Python `3.10–3.15` wheels, and zero production `unwrap()`/`expect()`.
- **Compatibility Rule (`V6ContractManifest::is_compatible_with`):** Series (`"v6"`) and all contract version numbers must match exactly; peer on-disk schema versions (`snapshot_schema_version`, `weights_payload_version`) must be `<=` the local build's supported versions.
