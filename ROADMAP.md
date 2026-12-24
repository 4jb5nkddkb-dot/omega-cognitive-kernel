# Omega Cognitive Kernel Roadmap

> **Latest Major Release (`v6.0.0`, Shipped):** See the **[v6.0 Bounded Autonomous Agent Roadmap](docs/ROADMAP_v6.0.md)**, **[v6.0 Frozen Contracts](docs/CONTRACTS_v6.0.md)**, and **[v6.0.0 Release Notes](docs/releases/RELEASE_NOTES_v6.0.0.md)** for the 4-crate Cargo Workspace (`omega-cognitive-core`, `omega-cognitive-agent`, `omega-cognitive-cli`, `omega-cognitive-kernel`), default `L2 BoundedReversible` autonomy ladder, `PlanGraph` dynamic replanning, multimodal `WorldState`, hybrid memory/Alaya v6 skills, `omega-agent` CLI, and Python `AgentRuntimeV6`.
>
> **Previous Major Baseline (`v5.0.x`):** See the **[v5.0 Subtraction & Contract Roadmap](docs/ROADMAP_v5.0.md)** and **[v5.0 Frozen Contracts](docs/CONTRACTS_v5.0.md)**.

This document records the historical multi-phase roadmap progression alongside the current release baseline.

The project is on the `v6.0.0` (`MIT OR Apache-2.0`) stable release line across GitHub Releases, crates.io (`omega-cognitive-core`, `omega-cognitive-agent`, `omega-cognitive-cli`, `omega-cognitive-kernel`), and PyPI (`omega-cognitive-kernel`, 18 wheels + reproducible sdist). On-disk snapshot schema is `7`, Adaptive Kernel Protocol v1 is Stable v1, and `V5ContractManifest` / `V6ContractManifest` are frozen and co-deployed.

## Planning principles

1. **Safety before autonomy.** Keep L1 self-modification disabled by default, preserve the independent L2 gate, keep `Destructive` actions fail-closed behind single-use HITL approval across all autonomy levels (`L0`–`L4`), and require bounded effects, explicit consequence feedback, and rollback paths for new mutation behavior.
2. **Evidence before product claims.** Do not describe L2 modulation or autonomy heuristics as an improvement until reproducible benchmarks demonstrate better or safer outcomes than the baseline.
3. **Compatibility is a feature.** Treat public Rust APIs, `V5ContractManifest` / `V6ContractManifest`, Python wrappers, `KernelSnapshot`, `AuditEvent`, JSONL formats, feature flags, and Rust `1.89` MSRV as compatibility surfaces.
4. **Operational visibility is mandatory.** New behavior must be inspectable through status, audit, trajectory, metrics, or an equivalent deterministic test artifact.
5. **Keep the open core focused.** Hosted multi-tenancy, managed policy packs, and enterprise control-plane features should remain separately scoped rather than silently expanding the public `MIT OR Apache-2.0` runtime.

## Current baseline

### Already shipped in the source tree (`v6.0.0`)

The current implementation provides the 4-crate Cargo workspace (`omega-cognitive-core` `no_std + alloc`, `omega-cognitive-agent`, `omega-cognitive-cli` shipping `omega-agent`, and the root `omega-cognitive-kernel` facade shipping `omega-kernel`), combining the `v6.0` Bounded Autonomous Agent engine (`AutonomyPolicy` / `AutonomyLease`, `PlanGraph` / `PlanFileStore` / `PlanExecutor`, `ReasoningRouter`, `WorldState` / `StateDelta`, `HybridMemoryStore` / `ParameterizedSkill`, `ToolRegistry` / `ToolPipeline` / `SkillSynthesizer`, authenticated HTTP+SSE `CollabServer`, `GitRepoHandler`, Python `AgentRuntimeV6`) with the full L0/L1/L2 kernel, `AdaptiveGuard` / `ScopedAdaptiveGuard`, MCP proxy/view, daemon runtime, dual-brain runner, and optional GUI dashboard.

### Completed Major Product Tracks (`v2.0` → `v6.0`)

- **`v6.0.0` — Bounded Autonomous Agent Workspace** ([v6.0 Roadmap](docs/ROADMAP_v6.0.md), [v6.0 Contracts](docs/CONTRACTS_v6.0.md))
- **`v5.0.0`–`v5.0.5` — Subtraction & Contract Freeze** ([v5.0 Roadmap](docs/ROADMAP_v5.0.md), [v5.0 Contracts](docs/CONTRACTS_v5.0.md))
- **`v4.0.0`–`v4.5.0` — Dual-Brain Computer Use, Docker Sandbox Fleet & Hardening** ([v4.0 Roadmap](projects/v4.0-dual-brain-computer-use/ROADMAP.md), [v4.2 Roadmap](projects/v4.2-hardening-and-adoption/ROADMAP.md))
- **`v2.0.0`–`v3.2.1` — Omega MCP Guard, Gatekeeper & Agent Runtime** ([v2.0](projects/v2.0-mcp-guard/ROADMAP.md), [v2.1](projects/v2.1-gatekeeper/ROADMAP.md), [v3.0](projects/v3.0-agent-runtime/ROADMAP.md))

### Language and build compatibility

- **Core Rust MSRV:** Core and non-GUI targets across the workspace require Rust `1.89` ([Cargo.toml](Cargo.toml), [CI workflow](.github/workflows/ci.yml)); the optional `gui` feature (`eframe 0.37`) is validated separately on Rust `1.95`.
- **Python:** The package declares CPython 3.10–3.15 support, and CI builds and tests a wheel for each version ([package metadata](pyproject.toml), [Python CI](.github/workflows/ci.yml)). The release workflow defines Linux, Windows, and macOS wheel build and install-test jobs for the same version range ([PyPI workflow](.github/workflows/release-pypi.yml)).
- **Python bindings:** Built with Rust `1.89+` and PyO3 `0.30.1` ([binding manifest](bindings/python/Cargo.toml), [binding CI](.github/workflows/ci.yml)).

### Known baseline gaps

The paired benchmark now distinguishes commits, counterfactual candidate/selection changes, and formally attributed L0 interventions. The 2026-11-26 ordinary-L2 experiments produced executable commits, but failed the preregistered reward criterion and did not reproduce the positive discovery estimate in validation. Spectral-control experiments also failed to demonstrate benefit and remain opt-in. Evidence across broader tasks and seed ranges is still needed. Full feature-matrix verification and release reproducibility remain ongoing work. Multi-tenant control-plane and workspace orchestration are intentionally deferred.

## Phase 0 — Stabilize and release the current line

**Priority:** P0

**Status:** Completed through `v1.8.1` (GitHub Releases, crates.io, and PyPI are synchronized at `v1.8.1` with HA leader fencing/CAS hardening, full sdist `benches/**/*`, and PEP 561 typing stub support).

**Objective:** Make the current 0.6.x behavior easy to verify, document, and release before adding new policy mechanisms.

### Work items

- Publish and verify the declared source line before presenting version-specific registry or tag installation commands.
- Keep schema v6 migration, L1/L2 independent gates, `L2Policy` execution attribution, current status fields, and fail-closed persistence semantics synchronized with source.
- Preserve the CI verification matrix for default, `--all-features`, Python, async, GUI, no-std, and WASM targets.
- Archive benchmark JSON with its full implementation commit, command, diagnostic-definition version, and stdout checksum; avoid unverifiable local-only evidence.
- Extend deterministic fault injection and resource-limit coverage as described in Phase 1.

### Exit criteria

- A clean checkout can run the documented Rust and Python verification commands.
- The declared source version, Python version, package metadata, release notes, and installation examples agree.
- API/architecture docs describe the actual schema v6 and current L1/L2 behavior.
- L2 benchmark artifacts can be regenerated and compared across commits with their diagnostic-definition version recorded.
- No release is presented as verified when a required matrix entry was skipped.

## Phase 1 — Reliability, determinism, and observability

**Priority:** P0/P1

**Objective:** Make a kernel run diagnosable and reproducible enough for real integration experiments.

### Work items

- Add explicit resource limits for case memory, trajectory size, audit growth, HTTP/tool response sizes, and checkpoint retention.
- Define stable versioning rules for `AuditEvent` and trajectory JSONL records, including additive-field handling and malformed-record behavior.
- Add snapshot integrity metadata or an equivalent corruption-detection strategy without weakening atomic replacement.
- Separate deterministic simulation fixtures from stochastic/default demos so regression tests can assert exact outcomes where appropriate.
- Expand `KernelStatus` and audit summaries only through documented additive changes; include persistence health and last-error visibility where safe.
- Add fault-injection tests for audit, trajectory, autosave, checkpoint, rollback, and interrupted-write paths.
- Provide a structured diagnostics/export command for a sanitized state summary that does not expose sensitive observations by default.

### Exit criteria

- Bounded resource behavior is documented and tested.
- A partial write, malformed line, or failed sidecar operation has a defined recovery behavior.
- A failing integration can identify the last successful step, audit offset, snapshot version, active gates, and checkpoint state.
- Deterministic fixtures cover L0 decisions, L1 patch acceptance/rejection, L2 commit/rollback, and restart restoration.

## Phase 2 — Adapter and language integration maturity

**Priority:** P1

**Objective:** Make the runtime practical to embed without requiring users to understand internal modules.

### Work items

- Publish a small, stable adapter contract for observer/executor implementations, including timeout, cancellation, error, and idempotency guidance.
- Give sync and async adapters equivalent documented semantics and feature-gated compile coverage.
- Improve Python parity for status, audit streaming, consequence feedback, L2 controls, and custom integration boundaries where safe; keep arbitrary Python callbacks out of the core until their safety model is specified.
- Add integration examples for restart recovery, custom state paths, checkpoint/rollback, audit polling, and bounded tool execution.
- Add a versioned configuration reference generated or checked against `KernelConfig` defaults.
- Provide a migration guide for users moving from older snapshots and older 0.5.x APIs.

### Exit criteria

- A Rust integrator can implement a real observer/executor from the integration guide and understand failure semantics.
- Python documentation accurately lists the supported surface and limitations.
- Examples cover the principal safe deployment patterns and run in CI where practical.
- Configuration and migration docs are validated against source defaults.

## Phase 3 — Evaluation-driven adaptation improvements

**Priority:** P1

**Objective:** Improve L1/L2 policy quality only when experiments show a measurable safety or performance benefit.

### Work items

- **Current decision (2026-11-28):** the unchanged `v0.7.1` matrix again failed its primary and independent-replication criteria. Stop this tuning route and do not advertise L2 as a demonstrated external-reward improvement. Preserve the measurement, attribution, and rollback machinery; do not change global defaults from this bounded fixture alone. See [`reports/l2-gain-matrix-2026-11-28.md`](reports/l2-gain-matrix-2026-11-28.md).
- Extend the fixed-seed scenarios beyond the existing stable, nonstationary, degraded, fixed-point, regime-shift, and cyclic-shift fixtures into noisy, adversarial, and high-risk environments. Prioritize external task outcomes over adding more runs of the same UCB fixture.
- Evaluate each new controller hypothesis with fixed L1/L2 ablations, paired seeds, confidence intervals, and preregistered acceptance criteria; do not resume stopped parameter-tuning routes without a new hypothesis.
- Track reward, prediction error, risk, action diversity, switching cost, patch frequency, rollback frequency, and defensive-mode duration.
- Retain bounded pre-action counterfactual analysis and its distinction from actual execution attribution; never substitute model self-evaluation for external reward.
- Keep experimental heuristics behind explicit configuration and label them as experimental until promoted.

### Exit criteria

- Benchmark reports distinguish proposal, commit, consequence, rollback, and final outcome.
- A change to L1/L2 includes a before/after benchmark artifact and regression tests.
- The project can state when a modulation strategy is beneficial, neutral, or harmful rather than treating every commit as success.

## Phase 4 — Operator and multi-workspace maturity

**Priority:** P1/P2

**Objective:** Improve local operations while keeping the public core single-process and auditable.

### Work items

- Add dashboard views for persistence health, event offsets, checkpoint retention, L1/L2 gate state, consequence feedback, and rollback history.
- Define workspace metadata and safe switching semantics for multiple local kernel state files.
- Add export/import and redaction workflows for audit, trajectory, snapshot, and benchmark artifacts.
- Add a local supervisor or orchestration library only after workspace lifecycle, locking, concurrency, and failure semantics are specified.
- Document concurrency expectations: single-writer state, multiple-reader audit/replay, file rotation, and process ownership.

### Exit criteria

- An operator can inspect, pause, checkpoint, roll back, export, and resume a local workspace without editing JSON by hand.
- Concurrent reader/writer behavior is covered by tests or explicitly constrained.
- Workspace operations do not silently mix state, audit, trajectory, or checkpoints between kernel instances.

## Phase 5 — Separate control-plane exploration

**Priority:** P2 / outside the default core

**Objective:** Explore multi-tenant and hosted orchestration without compromising the MIT runtime's simple safety model.

### Work items

- Write a separate architecture proposal for tenant isolation, authentication, authorization, quotas, encrypted state, key management, audit retention, and incident response.
- Define whether the control plane belongs in a separate repository/package or an explicitly optional layer.
- Specify a stable kernel service protocol based on versioned commands/events rather than exposing internal `kernel.inner.*` layout.
- Threat-model networked observers, remote executors, tool allow-lists, policy packs, and cross-tenant data paths.
- Prototype only after the local single-kernel persistence and compatibility contracts are stable.

### Exit criteria

- The control-plane design has a threat model, data ownership model, migration strategy, and operational SLOs.
- Hosted functionality is clearly separated from the public MIT core and does not change local default safety behavior.
- No multi-tenant feature is considered production-ready without isolation and recovery tests.

## v0.7.0 — Independent Layer Closed Loops & External Control Plane

**Prerequisite:** Complete `v0.6.x` P1 hardening (`#118` weight-history overflow protection) on `main`.

### Goal
Enable every non-empty combination of `(L0, L1, L2)` to form a self-contained, auditable closed loop in production—allowing `L1` and `L2` to operate either on top of `L0WorldLayer` or as an external strategy/meta-control plane for third-party runtimes.

### Core Design Principles
- **Static Intent vs. Runtime Gate Separation:** `LayerSwitches { l0, l1, l2 }` (and semantic `LoopPreset` variants) express static user configuration and are never mutated by runtime arbitration. Dynamic suppression (such as `L2` setting `blocks_l1_write` on steady state) is tracked strictly via `L1RuntimeGate` (`Disabled`, `Active`, `ShadowOnly`, `BlockedByL2`).
- **External Feedback Contract (`L0`-Optional):** Decouple `L1` and `L2` from direct `L0WorldLayer` coupling through a `no_std`-compatible telemetry contract (`StepTelemetry` / `ControlDirective` under `ClosedLoopKernel`), so `(0,1,0)`, `(0,0,1)`, and `(0,1,1)` modes run complete observe → patch/modulate → verify/rollback cycles against external executors.
- **Backward Compatibility:** Preserve existing `KernelConfig` defaults (`l0 = true, l1 = false, l2 = true`, i.e. `SteadyPrior`) and `self_modify_enabled` mappings during the `0.7.0` transition.

### Planned Phases
- [x] **Phase 1 — Config & Telemetry Contract (`config.rs`, `api.rs`):** Add `LayerSwitches`, `LoopPreset` (7 valid modes), `LoopMode`, `L1RuntimeGate`, `StepTelemetry`, and `ControlDirective` with `validate()` rejecting `(false, false, false)`. (#121)
- [x] **Phase 2 — Orchestrator Routing (`orchestrator.rs`):** Implement `ClosedLoopKernel::step_internal` and `step_external` pipelines, ensuring idempotent `step_id` handling, `l1_shadow_mode` dry-runs, and `auto_checkpoint_on_patch` rollbacks across both modes. (#122)
- [x] **Phase 3 — 7-Mode Verification & Surface Exposure (`tests/`, CLI, PyO3):** Add `tests/closed_loop_matrix.rs` covering all 7 closed loops and boundary cases (anti-oscillation without `L2`, `L2` write-block precedence, trajectory/weight-history bounds, `no_std`/`wasm` parity), and expose `LoopPreset` in `omega-kernel` CLI and `bindings/python`. (#123, #124, #125)

### Exit Criteria
- All 7 `(L0, L1, L2)` combinations pass end-to-end closed-loop and rollback tests with full `audit.rs` traceability.
- `KEEP_L0` zero-interference steady-state invariant holds under `(1,0,0)`, `(1,0,1)`, and `L2`-gated `(1,1,1)` runs.
- Existing `30+` CI checks (`std`, `no_std`, `wasm`, `gui`, Python bindings) pass without regression, and `CHANGELOG.md` / `README.md` examples are updated for `v0.7.0`.

## v0.8.0 — Persistent External Control Plane & Real-Engine Bridge

**Prerequisite:** `v0.7.1` released on GitHub Releases and PyPI with all 7 `(L0, L1, L2)` closed-loop presets, CLI, and PyO3 bindings aligned.

### Goal
Promote the 7-mode closed-loop control plane from an in-memory session prototype to a cross-process persistent, auditable runtime driven by the full `L1CognitiveLayer` and `L2MetaLayer` engines, backed by reproducible 7-mode benchmarks.

### Core Design Principles
- **Backward-Compatible Persistence:** Persist external closed-loop state (`last_external_step_id`, `CooldownTracker`, `last_checkpoint_id`) via optional `#[serde(default)]` snapshot fields without breaking existing `schema v6` state files.
- **Single Algorithm Source of Truth:** Bridge `StepTelemetry` (`signal_window`, `prediction_error`, `observed_risk`) into the real `L1CognitiveLayer` and `L2MetaLayer` controllers instead of maintaining simplified external-only threshold heuristics.
- **Reproducible Evidence:** Publish deterministic, multi-scenario benchmarks comparing all 7 `LoopPreset` modes so operators can choose presets based on measured latency, stability, and rollback behavior.

### Planned Phases
- [x] **Phase 1 — Persistent External State & Audit Trail (`persist.rs`, `audit.rs`, `api.rs`, `main.rs`):** Persist external `step_id`, `CooldownTracker`, and checkpoint state across process restarts; emit structured `AuditLog` entries on every `step_external` call, L2 gate block, and rollback; support `--no-save` and autosave in `omega-kernel step-external`. (#131)
- [x] **Phase 2 — Real L1/L2 Engine Bridge (`orchestrator.rs`, `api.rs`, `bindings/python`):** Route `StepTelemetry` through the core `L2MetaLayer` (Lyapunov potential, Hedge expert weights, meta-cache, `kl_prior_bias`) and `L1CognitiveLayer` patch evaluation, and expose enriched directive summaries in Rust and PyO3 bindings. (#133)
- [x] **Phase 3 — 7-Mode Benchmark Suite (`task.rs`, `main.rs`, `reports/`, `README.md`):** Add `omega-kernel benchmark-loops --scenario steady|shift|noisy --json` comparing all 7 `LoopPreset` combinations on error convergence, rollback count, steady-state residual, and step latency, and publish reproducible summary tables in `README.md`. (#135)
- [x] **Phase 4 — Boundary Hardening & Feature-Matrix Consolidation (`tests/`, `Cargo.toml`):** Add property-based / fuzz-style tests for `CooldownTracker`, out-of-order `StepTelemetry`, trajectory bounds, and weight-history squashing; evaluate consolidating redundant HTTP/async feature stacks while preserving MSRV 1.74 and Python MSRV 1.83. (#137)

### Exit Criteria
- Cross-process `omega-kernel --preset control-plane step-external` preserves idempotent `step_id`, cooldown backoff, checkpoints, and `AuditLog` replay across restarts.
- External `(0,1,0)`, `(0,0,1)`, and `(0,1,1)` modes run through the real `L1`/`L2` engines with full parity against internal modes.
- Reproducible 7-mode benchmark results are documented in `README.md` and `reports/`, and all CI checks (`std`, `no_std`, `wasm`, `gui`, CPython 3.10–3.15) pass without regression.

## v0.9.0 — Real-World Integration, Published Benchmarks & Lean CI

**Prerequisite:** `v0.8.0` released on GitHub Releases and PyPI with persistent external control plane, real `L2MetaLayer` bridge, and `benchmark-loops` CLI.

### Goal
Turn the `v0.8.0` runtime into an immediately adoptable control plane for real-world Python/Rust applications by shipping runnable integration examples, published 7-mode benchmark evidence, real `CheckpointStore` backing for external rollbacks, and leaner CI turnaround.

### Planned Phases
- [x]  **Phase 1 — Real-World Integration Examples (`examples/`, `examples/python/`):** Ship runnable Python examples (`llm_agent_guard.py`, `service_policy_adapter.py`) and a Rust external control-plane example demonstrating cross-process persistence, rollback, and `AuditLog` replay (#141).
- [x] **Phase 2 — Published 7-Mode Benchmarks & Preset Guide (`reports/`, `README.md`, `bindings/python/README.md`):** Record reproducible `benchmark-loops` results across `steady`, `shift`, and `noisy` workloads and publish a concise preset-selection guide in both Rust and PyPI READMEs. (#142)
- [x] **Phase 3 — Real `CheckpointStore` Backing for External Rollbacks (`src/api.rs`, `tests/`):** Optionally persist real `CheckpointStore` snapshots during `step_external` when `auto_checkpoint_on_patch` and `autosave` are enabled, unifying external control-plane checkpoints with `omega-kernel checkpoints` / `rollback` (#143).
- [ ] **Phase 4 — Lean CI, Devcontainer & Multi-Registry Release (`Cargo.toml`, `.github/workflows/`, `.devcontainer/`):** Add `paths-ignore` for docs-only PRs, add Codespaces `.devcontainer/devcontainer.json`, document recommended HTTP/async feature combinations, and publish `v0.9.0` across GitHub Releases, PyPI, and crates.io.

### Exit Criteria
- External developers can run Python and Rust real-world examples against `omega-cognitive-kernel` in under 3 minutes.
- Reproducible 7-mode benchmark tables are published in `reports/` and summarized in `README.md`.
- External control-plane checkpoints round-trip cleanly through `CheckpointStore` and CLI `checkpoints` / `rollback`.
- Docs-only PRs skip heavy wheel builds, and `v0.9.0` passes full CI and live verification on GitHub Releases, PyPI, and crates.io.

## v0.10.0 — Bounded Multi-Parameter Policy Space & 1.0-Ready Foundations

**Prerequisite:** `v0.9.0` released on GitHub Releases and PyPI with runnable Python/Rust examples, 7-mode preset selection guide, and real `CheckpointStore` UUID backing.

### Goal
Graduate the external control plane from single-scalar weight adjustments to a strictly bounded multi-parameter policy engine (`PolicySchema` / `ParameterSpec`) with automatic parameter rollback, while authoring every new API to Rust `1.0.0` standards (`BTreeMap`, `OmegaError`, `#[non_exhaustive]`).

### Planned Phases
- [x] **Phase 1 — Multi-Parameter Schema & Bounded Updates (`src/config.rs`, `src/persist.rs`, `src/api.rs`):** Add `PatchDirection`, `ParameterSpec`, `PolicySchema` using `alloc::collections::BTreeMap<String, f64>` (zero `0.x` dependency exposure), `ParamPatch` on `RulePatchPayload`, `active_params` on `ControlDirective`, and cross-process parameter persistence/rollback in `ExternalLoopState`. (#147)
- [x] **Phase 2 — Error Unification & PyO3 Exposure (`src/api.rs`, `bindings/python/`, `examples/python/`, `tests/`):** Replace `ClosedLoopSession`'s `type Error = String` with `OmegaError`, add optional `policy_schema_json` to `ClosedLoopSession.from_preset`, cover bounded clamping and cross-restart multi-parameter rollback in Rust/Python tests, and upgrade `examples/python/llm_agent_guard.py` to tune multi-parameter settings (`temperature`, `max_concurrency`, `retry_backoff_ms`). (#148)
- [x] **Phase 3 — Pluggable State Storage Boundary (`src/persist.rs`, `src/api.rs`):** Define a clean `StateStore` abstraction boundary for future server backends (SQLite/Redis) while keeping local file persistence as the zero-config default. (#149)

### Exit Criteria
- Multi-parameter `PolicySchema` updates stay strictly within `[min, max]` and `max_step` under noisy/degraded stress tests and restore exact pre-patch parameters across process restarts.
- All new `v0.10.0` public types avoid exposing `0.x` external crate types and use `OmegaError` for error reporting.
## v0.11.0 — Pluggable Storage Wiring & API Hardening

**Prerequisite:** `v0.10.0` released with `PolicySchema`, `OmegaError` unification, and `StateStore` trait definitions.

### Goal
Clear all remaining P0 architectural and SemVer blockers before freezing `v1.0.0`: remove `0.x` external crate exposure (`hashbrown`) from public Rust signatures, wire `StateStore` directly into `Kernel` / `ClosedLoopSession`, add `#[non_exhaustive]` forward-compatibility guards, and couple `L2` confidence into multi-parameter step sizing.

### Planned Phases
- [x] **Phase 1 — Wire `StateStore` into `Kernel` (`src/persist.rs`, `src/api.rs`, `tests/`):** Store `Box<dyn StateStore>` inside `Kernel` (defaulting to `FileStateStore`), add `Kernel::open_with_store(...)`, and route `Kernel::save()` / `ClosedLoopSession` persistence through the pluggable store so in-memory and future SQLite/Redis backends work natively. (#153)
- [x] **Phase 2 — Eliminate Public `0.x` (`hashbrown`) Exposure (`src/api.rs`, `src/orchestrator.rs`, `src/persist.rs`, `src/l2/`):** Replace public `hashbrown::HashMap` exposure with `alloc::collections::BTreeMap`, including adapter traits and other public map fields; retain hash collections only in private implementation code. The external consumer compile regression is in [tests/public_btreemap_api.rs](tests/public_btreemap_api.rs); compatibility and migration guidance is in [CHANGELOG.md](CHANGELOG.md), [ARCHITECTURE.md](ARCHITECTURE.md), and [docs/INTEGRATING.md](docs/INTEGRATING.md). (#154)
- [x] **Phase 3 — Forward Compatibility & L2 Step Coupling (`src/audit.rs`, `src/api.rs`, `src/config.rs`):** Apply `#[non_exhaustive]` to evolving public enums and output structs (`AuditEvent`, `ControlDirective`, `L2PriorPayload`, `RulePatchPayload`, `LoopPreset`, `L1RuntimeGate`), scale `PolicySchema` step sizes with L2 stability (`alpha` / `lyapunov_potential`), and enable `missing_docs` auditing on public items. (#155)

### Exit Criteria
- Zero `0.x` third-party crate types (`hashbrown`) appear in public Rust API signatures.
- `Kernel::open_with_store(Box::new(MemoryStateStore::new()))` passes full closed-loop and rollback tests with zero disk I/O.
- Public evolving structs and enums carry `#[non_exhaustive]`, and all CI checks (`std`, `no_std`, `wasm`, `gui`, CPython 3.10–3.15) pass cleanly.


## v0.12.0 — 0.x API Encapsulation, Surface Tightening & Docs Audit

**Prerequisite:** `v0.11.0` pluggable storage wiring and API hardening complete on `main`.

### Goal
Continue 0.x API polishing: encapsulate remaining public `Kernel` fields, tighten crate-level public surface and feature boundaries, and complete documentation and trait audits.

## Planned Phases
- [x] **Phase 1 — `Kernel` Encapsulation & Replay Forward Compatibility (`src/api.rs`):** Encapsulate the remaining 7 `pub` fields on `Kernel` behind accessor methods, implement `Debug` for `Kernel`, and add `#[non_exhaustive]` to `TrajectoryReplaySummary` and `TrajectoryReplayRow`. (#169, #170, #176)
- [x] **Phase 2 — Public Surface & Feature Boundary Tightening (`src/lib.rs`, `Cargo.toml`):** Remove public exposure of `chrono::DateTime` from `now_utc()` in `src/lib.rs`, evaluate narrowing internal `pub mod` surface area, and clarify `[features]` boundaries in `Cargo.toml`. (#171, #172)
- [x] **Phase 3 — Documentation & Trait Audit:** Enable `missing_docs` auditing, add `doc_cfg` annotations and runnable doctests, and audit `Debug`, `Error`, `Send`, and `Sync` implementations across public types. (#182)
- [x]  **Phase 4 — Extended Delivery (Benchmarks, SQLite, Python Typing & Hardening):** Add Criterion microbenchmarks (`benches/core_bench.rs`) and complete non-test `unwrap()`/`expect()` audit (#180); add optional `sqlite` feature with `SqliteStateStore` (#181); add Python PEP 561 type stubs and in-memory mode (#183); complete security and numerical hardening across SSRF guards, L2 gating, non-finite values, step saturation, audit shim clamping, and Python 3.10+ checks (#173–#179).

### Exit Criteria
- `Kernel` exposes accessors instead of raw `pub` fields, implements `Debug`, and replay summary/row types carry `#[non_exhaustive]`.
- `now_utc()` no longer leaks `chrono::DateTime` in the public API, internal module visibility is tightened, and `[features]` boundaries are documented.
- `missing_docs` passes with runnable doctests, `doc_cfg` is configured, and public types satisfy `Debug` / `Error` / `Send` / `Sync` audits.

## v0.13.0 — Production Ergonomics, Observability & Ecosystem Polish

**Prerequisite:** `v0.12.0` 0.x API encapsulation, surface tightening, docs audit, and extended hardening complete on `main`.

### Goal
Continue 0.x production-readiness polishing across structured observability, multi-session/async ergonomics, and fuzzing/regression compatibility verification.

### Planned Phases
- [x] **Phase 1 — Structured Observability & Diagnostics:** Standardize structured `tracing` spans and events across L0/L1/L2/orchestrator/persist, add read-only metrics snapshot export (such as `Kernel::metrics_snapshot()` for Prometheus/OpenTelemetry integration), and strengthen correlation IDs across audit and telemetry records. (#186)
- [x] **Phase 2 — Multi-Session & Async Ergonomics:** Provide an async persistence bridge for `StateStore`, expand `SqliteStateStore` concurrent multi-session, WAL contention, and crash-recovery tests, and improve Python context management (`with ClosedLoopSession`) and async integration ergonomics. (#185, #188, #189)
- [x] **Phase 3 — Fuzzing, Property Testing & Compatibility Matrix:** Expand property-based and fuzz testing for untrusted inputs (`PolicySchema` JSON, `WeightsPayload`, `KernelSnapshot` v6, `AuditLog` replay, `http_get` SSRF boundaries), add `core_bench` performance regression baseline checks to CI, and verify end-to-end upgrade compatibility from `v0.10.0` snapshots. (#187)
- [x] **Embedded Gate Addition (Concurrent):** Rust 1.74 `thumbv7em` bare-metal `no_std` CI gate and compilation fixes (#190, #191).

### Exit Criteria
- Structured `tracing` spans/events and `Kernel::metrics_snapshot()` expose correlated diagnostics across L0/L1/L2, orchestrator, and persistence.
- `StateStore` async bridging, `SqliteStateStore` WAL/crash-recovery tests, and Python `with ClosedLoopSession` context management pass CI cleanly.
- Fuzzing/property suites, `core_bench` CI regression checks, and `v0.10.0` snapshot upgrade compatibility pass without regressions.

## v0.14.0 — Embedded/WASM Parity, Python/CLI Ergonomics & Soak Hardening

**Prerequisite:** `v0.13.0` 0.x observability, async/session ergonomics, fuzzing/compatibility matrix, and `thumbv7em` bare-metal `no_std` gate complete on `main`.

### Goal
Continue 0.x polishing across embedded/WASM target parity, Python/CLI feature parity, operational metrics export, and deterministic long-running soak verification.

### Planned Phases
- [x] **Phase 1 — Embedded no_std & WASM Parity:** Add the `wasm32-unknown-unknown` check alongside the `thumbv7em` gate, document embedded/WASM integration, and test bounded `CaseMemory` entry counts under a no-default-features build. (#193)
- [x] **Phase 2 — Python & CLI Feature Parity:** Expose Python `Kernel.metrics_snapshot()` and `Kernel` context-manager support (`__enter__`/`__exit__`), add optional SQLite storage to the CLI through `--store sqlite://<path>`, and sync examples. (#194, #196)
- [x] **Phase 3 — Operational Metrics Export & Long-Running Soak Tests:** Add zero-external-dependency Prometheus exposition on `KernelMetricsSnapshot`, a fixed-seed 256-step L1/L2 toggle soak for bounded state and finite metrics, and SQLite persistence checks across ten restart cycles. (#195)

### Exit Criteria
- `thumbv7em` `no_std` and `wasm32-unknown-unknown` CI checks pass with documented bounded-memory guarantees and integration guidance.
- Python bindings (`.pyi` + runtime) expose `Kernel.metrics_snapshot()` and `Kernel` context manager, and CLI supports feature-gated `sqlite://<path>` storage with updated examples.
- `KernelMetricsSnapshot::to_prometheus_text()`, the deterministic 256-step soak, and ten-cycle SQLite restart checks pass CI without memory/rotation drift or persistence inconsistency.

## v0.15.0 — Lean Dependency Graph, Supply-Chain Governance & Docs Hygiene

**Prerequisite:** Complete the v0.14.0 embedded/WASM, Python/CLI, and metrics/soak phases on `main`.

### Goal
Make the dependency graph easier to audit and maintain, strengthen supply-chain checks, and keep current documentation accurate while preserving the portable core and the 0.x compatibility line.

### Compatibility guardrails
- Evaluate the proposed Rust 1.89 next-release MSRV while preserving `no_std` plus `alloc`, `#![forbid(unsafe_code)]`, and `#![warn(missing_docs)]`.
- Add no external crate dependencies; remove or isolate unnecessary dependencies only when the supported feature and target matrix remains green.
- Keep optional integrations opt-in and prevent host-only dependencies from leaking into portable builds.

### Planned Phases
- [x] **Phase 1 — Lean Dependency Graph & Feature Boundaries:** Classify direct and transitive dependencies by feature and target, remove unused dependencies, separate CLI/diagnostic tools from the core feature set where appropriate, and verify default, optional, the proposed Rust 1.89 toolchain, `no_std`, and WASM builds. (#199)
- [x] **Phase 2 — Supply-Chain Governance:** Define auditable dependency-update, vulnerability-advisory, license, and exception policies; validate lockfile and source provenance with existing CI tooling, without adding runtime dependencies. (#200, #201)
- [x] **Phase 3 — Documentation Hygiene:** Keep current guides aligned with the feature graph and public API, retain superseded references in a clearly marked archive, and validate internal Markdown links offline across the repository. (#197, #198)

### Exit Criteria
- The documented feature graph matches the manifest, unused dependencies are removed or explicitly justified, and supported portability gates remain intact.
- Dependency, advisory, license, and provenance checks are repeatable and have a documented response path.
- Current documentation is clearly distinguished from historical snapshots, archived links resolve, and the offline Docs Links check passes.

## Adaptive Kernel Protocol v1 — proposed adaptive contract

**Status:** Stable v1 protocol (Phases 0–4 complete; crate stays in `0.x` line). See [the design](docs/ADAPTIVE_V1.md), [Phase 3 evaluation](reports/adaptive-v1-eval-2026-11-30.md), and [Phase 4 stabilization review](docs/archive/ADAPTIVE_V1_STABILIZATION_REVIEW.md).

### Goal

Add an auditable external adaptation lifecycle with explicit observation, immutable policy proposals, host execution receipts, and outcome attribution. Reuse the existing L0/L1/L2 runtime and bounded policy surface rather than introducing another cognitive layer.

### Guardrails

- Default to keep; shadow proposals are non-executable and active adaptation requires an explicit gate.
- Bind every proposal, actual execution, and outcome by stable IDs and policy versions.
- Reject non-finite or conflicting inputs; unknown execution outcomes require reconciliation.
- Keep legacy APIs and all seven presets working; protocol stability and crate `1.0.0` are separate decisions.

### Planned phases

- [x] **Phase 0 — Contract and failure model:** Review state transitions, single pending active proposals, idempotency, persistence boundaries, and JSON conformance vectors.
- [x] **Phase 1 — Durable shadow loop:** Add additive `adaptive` APIs, schema-v7 migration, execution/outcome attribution, and crash-recovery tests without active changes.
- [x] **Phase 2 — Explicit active integration:** Deliver full policy snapshots, bounded rollback advice, and Rust/Python host examples.
- [x] **Phase 3 — Controlled evaluation:** Compare against shadow using external outcomes, paired seeds, independent validation, and preregistered safety criteria.
- [x] **Phase 4 — Stabilization decision:** Review protocol and crate versioning separately after compatibility and evidence gates.

## Cross-cutting backlog

| Area | Next useful increment | Success signal |
|---|---|---|
| Versioning | Single source/release narrative | README, Cargo, Python, tags, and release docs agree |
| Persistence | Fault injection and corruption recovery | Failed writes never appear as successful steps |
| Audit | Event/trajectory compatibility contract | Consumers tolerate additive fields and can resume polling |
| Safety | Explicit L1/L2 policy matrix | Gate behavior is visible in tests, status, and docs |
| Evaluation | Fixed-seed baseline artifacts | L2 claims are backed by reproducible comparisons |
| Integrations | Adapter timeout/error contract | Custom adapters can handle failure without internal knowledge |
| Python | Documented supported parity | Python API docs match the compiled wrapper |
| Operations | Workspace export/redaction | Operators can inspect and share safe diagnostics |
| Governance | Security/PR/release documentation | Contributors can validate and report changes consistently |

## Explicit non-goals for the next line

The next release line should not add arbitrary code execution as a policy mechanism, silently enable L1 self-modification, claim learning improvements without benchmark evidence, break old snapshots without migration, expose internal `kernel.inner.*` layout as a stable API, or introduce hosted multi-tenancy into the default local crate.

## How to update this roadmap

Every completed item should link to its implementation, tests, documentation, and benchmark evidence where applicable. When a roadmap item changes public API, snapshot schema, audit events, safety defaults, or feature flags, update `CHANGELOG.md`, the relevant API/architecture document, and the corresponding Memory Bank files. Record deferred work with a reason rather than leaving ambiguous checkboxes.
