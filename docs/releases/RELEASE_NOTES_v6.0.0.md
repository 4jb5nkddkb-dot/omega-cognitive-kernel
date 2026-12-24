# Omega Cognitive Kernel v6.0.0

Released on 2026-12-24.

`v6.0.0` evolves `omega-cognitive-kernel` from a bounded governance/adaptation kernel into a **Bounded Autonomous Agent** workspace while preserving `#![forbid(unsafe_code)]`, `no_std + alloc` portability, WASM support, Rust 1.89 MSRV, and deterministic fail-closed safety invariants.

## Highlights

### 1. Cargo Workspace & Frozen `v6.0` Contracts (`#534`, `#535`)
- Modularized the workspace into four publishable crates under a unified namespace:
  - `omega-cognitive-core` (`lib`: `omega_core`, `no_std + alloc`): frozen `V6ContractManifest`, `AutonomyLevel`, `EntropyWatchdog`, `TokenBook`, and constant-time crypto primitives.
  - `omega-cognitive-agent` (`lib`: `omega_agent`): full bounded autonomous agent engine.
  - `omega-cognitive-cli` (`lib`: `omega_cli`, `bin`: `omega-agent`): standalone agent CLI (`contract`, `autonomy-check`, `plan-validate`, `fix-repo`, `world-inspect`, `memory-consolidate`, `top`, `collab-serve`).
  - `omega-cognitive-kernel`: root facade crate preserving full backward compatibility.
- Default autonomy posture is `L2BoundedReversible`: read/click-safe actions and checkpointed reversible writes execute autonomously, `L3`/`L4` require HMAC-SHA256 signed `AutonomyLease` tokens with automatic downgrade on budget/TTL/drift violations, and `Destructive` actions always require single-use HITL approval.

### 2. Multi-Step DAG Planning, Tiered Reasoning & Autonomous Repo Bug-Fixing (`#536`)
- Added `GoalSpec`, acyclic `PlanGraph` DAG scheduling, fail-closed downstream freezing, Verifier-gated `PlanPatch` local replanning, and crash-safe atomic `PlanFileStore`.
- Added `ReasoningRouter` (`Fast` / `Planner` / `Verifier`) with per-`(role, backend)` half-open circuit breakers, failover, JSON schema repair, and `ModelProviderReasoningAdapter` for OpenAI-compatible / Ollama providers.
- Added `GitRepoHandler` and `PlanExecutor` for the North Star autonomous Git repository bug-fixing loop with canonical path containment, bare-binary allowlists, exact byte-level + Git `HEAD` rollback checkpoints, and transitive LIFO multi-checkpoint rollback.

### 3. Multimodal World Model, Hybrid Memory & Active Tool Orchestration (`#537`, `#538`)
- Added incremental `WorldState`, `StateDelta`, `StatePredicate`, `RepoPerceptionAdapter`, `MultimodalSummaryAdapter`, and `CompositePerception` separating `SensorDegraded`, `EnvironmentTampered`, and `ModelMismatch`.
- Added `HybridMemoryStore` (BM25 + signed feature-hashed dense vector RRF + Unicode/CJK tokenization), SHA-256 tamper-sealed & instantly revocable Alaya v6 `ParameterizedSkill` distillation, `NegativeConstraint` failure-lesson injection, `ToolRegistry` Top-K semantic selection, `ToolPipeline`, and fail-closed `SkillSynthesizer`.

### 4. Collaboration Protocol, Python `AgentRuntimeV6` & Comprehensive Security Hardening (`#539`, `#540`, `#541`)
- Added `CollabHub` / `CollabServer` authenticated HTTP + SSE collaboration endpoints (`/api/v6/*`) with constant-time SHA-256 Bearer verification, strict CSRF `Origin` & `Sec-Fetch-Site` checks, bounded concurrency, `Last-Event-ID` + `retry` SSE snapshots, and `PlanNodeStatus::Approved` HITL handoff.
- Added Python `AgentRuntimeV6` (with `attach_lease`, `PathLike` support, GIL release on repo inspection, `mypy`-clean `.pyi` stubs, and `pytest` coverage) and `v6_contract_manifest()`.
- Completed comprehensive adversarial audit and two hardening passes (`#540`, `#541`) resolving all 22 findings (3 Critical, 8 High, 7 Medium, 4 Low) with dedicated P0/P1 regression suites, CLI smoke tests, zero broken `rustdoc` intra-doc links, pinned Wasmtime SHA-256 verification, and full MSRV workspace CI coverage.
