# Architecture — Omega Cognitive Kernel

**Source baseline:** `10.0.0`
**State schema:** `7`
**Positioning:** Two-layer Bounded Autonomous Agent Engine built on a deterministic, fail-closed, training-free cognitive safety kernel.

```text
External Clients (CLI / TUI / Authenticated HTTP+SSE / MCP)
  -> Layer 2: Bounded Autonomous Agent (`omega-cognitive-agent`, `std`)
       PlanGraph DAG · WorldState/StateDelta · ReasoningRouter · HybridMemoryStore/Alaya v6 · ToolRegistry/SkillSynthesizer
  -> Layer 1: Deterministic Safety & Cognitive Kernel (`omega-cognitive-core`, `no_std + alloc`, + root facade)
       AutonomyLadder (L0-L4, default L2) · AutonomyLease · TokenBook · World (L0) -> Reflect & patch (L1) -> Meta-modulate (L2)
```

## Workspace crate architecture (`v10.0.0`)

The repository is organized as a 4-crate Cargo workspace (preserving full backward compatibility through the root facade crate):

| Path | Published crate (`crates.io`) | Library / Binary | Responsibility |
|---|---|---|---|
| `crates/omega-core` | `omega-cognitive-core` | lib `omega_core` | `#![forbid(unsafe_code)]`, `no_std + alloc` / WASM core: frozen `V6ContractManifest`, `AutonomyLevel`, `EntropyWatchdog`, `TokenBook`, constant-time SHA-256/HMAC primitives |
| `crates/omega-agent` | `omega-cognitive-agent` | lib `omega_agent` | `std` autonomous agent engine: `AutonomyPolicy` / signed `AutonomyLease`, `PlanGraph` / `PlanFileStore` / `PlanExecutor`, `ReasoningRouter`, `WorldState` / `StateDelta` / `CompositePerception`, `HybridMemoryStore` / `ParameterizedSkill`, `ToolRegistry` / `ToolPipeline` / `SkillSynthesizer`, `CollabHub` / `CollabServer`, and `GitRepoHandler` |
| `crates/omega-cli` | `omega-cognitive-cli` | lib `omega_cli`, bin `omega-agent` | Standalone `v6.0` agent CLI (`contract`, `autonomy-check`, `plan-validate`, `fix-repo`, `world-inspect`, `memory-consolidate`, `top`, `collab-serve`) |
| `.` (root) | `omega-cognitive-kernel` | lib `omega_cognitive_kernel`, bin `omega-kernel`, optional `omega-dashboard` | Compatibility facade re-exporting core/agent APIs plus L0/L1/L2 kernel, `AdaptiveGuard`, MCP proxy/view, daemon runtime, dual-brain runner, and PyO3 bindings (`bindings/python`) |

See [`docs/CONTRACTS_v6.0.md`](docs/CONTRACTS_v6.0.md) and [`docs/ROADMAP_v6.0.md`](docs/ROADMAP_v6.0.md) for the frozen `v6.0` contracts and architectural details.

## Design stance

Omega patches a bounded policy surface, remembers the effect, measures the consequence, and rolls back when needed. It does not update model weights or evaluate arbitrary code as a policy mechanism. The behavior-changing policy object is the structured `RuleEffect`.

The runtime is designed around four invariants:

1. **Bounded mutation:** `RuleEffect::sanitize` clamps numeric fields and removes unknown action preferences.
2. **Explicit gates:** L1 and L2 mutation channels have separate switches and safe defaults.
3. **Durable observability:** audit, trajectory, checkpoint, and snapshot failures are not silently ignored.
4. **Offline inspectability:** trajectory replay and audit polling do not re-execute the external world.

## Generic runtime composition

The public `Kernel<O, D, E>` fixes the predictor to `ModelBasedPredictor` while injecting observer, decision maker, and executor boundaries:

```text
Kernel<O, D, E>
  -> OmegaOrchestrator<O, ModelBasedPredictor, D, E>
     -> L0WorldLayer<O, ModelBasedPredictor, D, E>
     -> L1CognitiveLayer
     -> L2MetaLayer
```

The defaults are `MultiModalObserver`, `ConstrainedDecisionMaker`, and `SandboxedExecutor`. `BanditKernel` substitutes `BanditUcbDecisionMaker` for standard two-armed bandit decisions; `Kernel::with_bandit_ucb(path)` constructs that specialization.

`OmegaOrchestrator` also owns the current L0 bias map, constraint map, and total step counter. `MemoryFacade` belongs to L0 and composes case memory, strategy memory, CAS metrics, and the active `RuleEffect`.

## One-step control loop

`Kernel::step(goal)` takes an optional pre-step snapshot, then calls the orchestrator. The orchestrator executes:

```text
1. Build Intent(goal, priority=1.0, bias_from_memory)
2. L0WorldLayer::step
   a. Observer::observe
   b. MemoryFacade::retrieve(goal, k=5)
   c. Predictor::predict
   d. DecisionMaker::decide under constraints
   e. Executor::execute
   f. Compute prediction error from uncertainty + action term
   g. Learner::update cases, strategies, and CAS
3. L1CognitiveLayer::process trajectory
4. Build SystemState from active modules and CAS metrics
5. L2MetaLayer::step
6. Install returned biases, constraints, and optional effect nudge
7. Persist audit events, trajectory, checkpoints, and state
```

L0 prediction error is clamped to `[0.05, 1.0]`. `stabilize` and `exploit` contribute a small negative action-quality term, while `explore` contributes a positive term. The exact simulation behavior is not a guarantee for real-world adapters.

## Two independent mutation gates

`RuleEffect` can be changed through two separate channels:

| Channel | What changes | Gate | Default |
|---|---|---|---:|
| **L1 patch** | Discrete `CognitivePatch` and versioned active-module/effect commit | `self_modify_enabled` | `false` |
| **L2 modulation** | Validated expert/KL-prior policy snapshot for a subsequent L0 decision | `l2.enabled` | `true` |

L1 increments its patch cooldown, distills the trajectory, and stops with `self_modify_enabled=false` when disabled. When enabled, it builds reflection context from CAS error, strategy weights, and recent case errors; sanitizes and sandbox-validates the candidate; then installs the effect and commits the versioned store. Rejected candidates do not change the active effect.

L2 continues metric evaluation when disabled, but returns no intervention and clears fixed-point dwell state. New kernels enable L2 by default while L1 remains disabled. Call `set_l2_enabled(false)` for a monitoring-only baseline.

## Canonical risk taxonomy (single authoritative implementation)

All subsystems share one four-level risk scale defined in
`omega-core` (`crates/omega-core/src/safety/risk.rs`): `Read` <
`ClickSafe` < `ReversibleWrite` < `Destructive`, with snake_case wire
labels and `parse_risk_tier` as the only parser. The historical desktop
`input` label is accepted on read as `ReversibleWrite` for persisted
macros; new data is written as `reversible_write`.

Domain views are derived from that scale rather than redefining it:

| Domain type | Home | Relationship to `RiskTier` |
| --- | --- | --- |
| `omega_agent::ActionRiskTier` | `omega-agent` autonomy policy | Type alias of `RiskTier`; `parse_action_risk_tier` delegates to `parse_risk_tier` |
| Dual-Brain `ActionRiskTier` | Root `dual_brain` module | Type alias of `RiskTier`; `ACTION_RISK_INPUT` preserves the historical form-entry meaning |
| `ToolRiskTier` (`ReadOnly` / `ReversibleWrite` / `Destructive`) | Root runtime MCP tool matrix | Explicit bidirectional conversion: `ReadOnly` ↔ `Read`, `ClickSafe` → `ReadOnly`, and the two mutating tiers map to themselves |

Ordering, mutation predicates (`is_mutating`, `is_destructive`), labels,
and parsing therefore have exactly one implementation. Domain code may
keep historical type names and wire compatibility, but it must not grow
a second risk enum or parser.

The root crate still hosts the CLI binaries, the generic runtime, and
the desktop dashboard. Splitting those into separate crates is a
gradual, follow-up program (extract the dashboard first, then the CLI
entry points, keeping the library API stable); this document records
the direction and the already-completed risk convergence rather than
claiming a big-bang crate split has happened.

## L2 fixed-point and consequence loop

`L2MetaLayer` contains a `MetaMonitor`, `EmergenceDetector`, `OmegaDayanFixedPoint`, and a resident controller. The controller maintains trust, discounted-Hedge/IPS experts, an online Dayan residual, a bounded Lyapunov certificate, and a small context cache. It tracks:

```text
metrics
in_fixed_point / dwell_steps
last_alignment_score
commit_threshold / cooldown
last_consequence_score
negative_consequence_streak
stable_consequence_steps
defensive_mode
awaiting_consequence
reward/error change scores
rollback_effect
```

A proposal is executable only when the active expert, trust, model confidence, cooldown, defensive-mode, and Lyapunov gates all permit it. The immutable committed `L2Policy` supplies a prior and beta for the next cycle's KL-regularized action distribution; it does not directly alter reward estimates or bypass L0 dwell/margin/safety checks. Invalid, dormant, held, vetoed, malformed, and `KEEP_L0` snapshots collapse to zero intervention. For a frozen Dayan target, residual relaxation is `r+ = (1 - lambda)r`; this contraction claim does not extend to a moving target or to external task recovery.

`observe_l2_consequence(reward_delta, error_delta, risk_delta)` computes:

```text
consequence_score =
    0.60 * reward_delta
  - 0.25 * error_delta
  - 0.15 * risk_delta
```

A score below `-0.05` marks a negative consequence, extends cooldown, leaves fixed-point mode, and can activate defensive mode after repeated negatives. The saved `rollback_effect` is returned when the negative consequence qualifies. Positive consequences increase stable consequence steps, clear negative streaks, and can recover defensive mode after a strong enough result.

## Persistence model and schema v7

The default state path is `.omega/state.json`. Sidecars are placed beside it:

```text
.omega/
├── state.json          # KernelSnapshot, CURRENT_SCHEMA_VERSION = 7
├── audit.jsonl         # append-only AuditRecord stream
├── trajectory.jsonl    # optional per-step replay source
└── checkpoints/        # complete rollback snapshots
```

`KernelSnapshot` persists total steps, biases, constraints, CAS metrics, `RuleEffect`, cases, strategies, active modules, patch history, L1 self-modification/cooldown state, UCB decision state, the resident L2 controller, bounded cache, Dayan residual, pending/applied policy snapshots, and a per-instance case-replay cursor.

Loading migrates v0 or missing-version snapshots through v1–v6 to v7 (legacy snapshots never gain active Adaptive v1 permission implicitly). Missing legacy safety fields default to L1/L2 disabled, a warm patch cooldown, no rollback effect, and `KEEP_L0` policy snapshots. Migrating with L2 disabled clears any restored pending/applied intervention and forces the controller dormant. A snapshot with a version newer than the supported schema is rejected. A schema bump requires a migration function, compatibility tests, and release documentation.

Saving serializes schema v7 to a same-directory temporary file, calls `sync_all`, and atomically renames it over the state path. Temporary files are removed on failure. Audit append, trajectory write, and autosave errors propagate through `Kernel::step`; a step must not report success after dropping a durable transition. External execution happens before these writes, so a returned error cannot imply that an executor's side effect was rolled back.

## Audit and replay ordering

The audit event stream is the public `KernelEvent` alias and includes step, patch, checkpoint, rollback, task, tool-gate, fixed-point, and L2 modulation events. During a step, the durable sequence is:

```text
Step
-> FixedPointEntered / FixedPointExited, if applicable
-> L2ModulationProposed / L2ModulationCommitted, if applicable
-> trajectory append, if enabled
-> pre-patch Checkpoint, if saved successfully
-> PatchAccepted or PatchRejected, if applicable
-> autosave, if enabled
```

In-process event hooks fire only after each individual audit append succeeds. External consumers can use `AuditLog::byte_len` and `poll_after` to read complete JSONL records from a byte cursor; incomplete trailing lines are retained for a later poll and file truncation causes resynchronization. Malformed complete records return a path, line, and byte-offset error rather than being silently discarded.

Trajectory replay summarizes existing JSONL rows without re-executing the world. It reports row/patch counts, first/last average error, action counts, and a tail of step/action/patch/error/goal fields.

## Feature and portability boundaries

Core and non-GUI targets require Rust `1.89` (earlier `v0.14.x` releases supported Rust `1.74`); the optional `gui` feature requires Rust `1.95`. The `std` feature gates product-facing filesystem, audit, configuration, task, and persistence modules. Optional feature groups provide TOML, `ureq`, `reqwest`, GUI, async adapters, WASM support, and docs.rs attributes. The `msrv` feature gives CI a focused core feature set without optional network and TOML integrations.

The portability goal is to keep core data types and orchestration usable in reduced environments, while filesystem persistence, network adapters, GUI, and some task utilities remain host-feature concerns.

## Compatibility boundaries

Stable design contracts are the bounded `RuleEffect` surface, independent L1/L2 gates, schema migration, fail-closed persistence, named `KernelStatus` fields, and additive tagged audit events. The following remain experimental and must not be treated as stable integration contracts:

- `kernel.inner.*` layout.
- Exact L1/L2 heuristic formulas and thresholds beyond documented defaults.
- Exact trajectory JSON field set.
- Internal dashboard/workspace structures.
- Benchmark outcomes before reproducible evidence establishes a benefit.

### Public map types

Public Rust fields and adapter signatures that expose string-keyed maps use `alloc::collections::BTreeMap`; `hashbrown` remains an internal implementation detail and is not part of the public API. Map iteration is key-ordered. Replacing a `hashbrown::HashMap` in an application therefore requires changing the affected field or adapter type to `BTreeMap`. The serialized snapshot field names and values are unchanged, so this API migration does not require a state-schema version bump.

## Body bus, hybrid prediction, weights, and safety primitives

- **Hybrid predictor and weight management**: `hybrid_predictor` (`src/l0/hybrid_predictor.rs`, exporting `HybridWorldPredictor`) provides hybrid world-model prediction, while `weights` (`src/memory/weights.rs`, exporting `export_weights`, `verify_weights`, `migrate_payload`, and `squash_delta_history`) handles weight snapshot verification, payload schema migration, and incremental delta compression.
- **L1/L2 collaborative safety boundaries**:
  - `l1_shadow_mode` runs dry-run validation of proposed L1 changes without mutating committed state.
  - `L2MetaLayer::blocks_l1_write` enforces L2-priority write mutual-exclusion arbitration so L1 cannot overwrite state while L2 holds write precedence.
  - `OmegaOrchestrator::run_once` performs automatic rollback if post-step invariants or validation checks fail.
  - `CodeSandbox` performs static rule, keyword, and bounds checking only—it does **not** compile or execute arbitrary code.
- **Built-in authorization and cryptographic primitives**: `TokenBook` implements built-in capability authorization using pure-Rust SHA-256 / HMAC-SHA256 primitives, while `Vault` uses `PBKDF2-HMAC-SHA256` key derivation and **XChaCha20-Poly1305** (with a 24-byte OS CSPRNG random nonce) for sealed storage while retaining read-only compatibility for legacy v1 payloads. These primitives and cryptographic wrappers have **not** undergone an external independent security audit.
  
## Independent layer closed loops (v0.7.0 - v0.10.0)

- **Static layer switches vs. dynamic runtime gate**: `LayerSwitches` and 7 `LoopPreset` configurations control static per-layer enablement (`L0`/`L1`/`L2`) independently from the dynamic `L1RuntimeGate`, allowing each closed loop to be toggled or isolated without altering runtime gating heuristics.
- **External telemetry closed-loop contract**: `ClosedLoopSession` drives external host loops via `StepTelemetry` inputs and `ControlDirective` outputs across both Rust (`omega-kernel step-external`) and Python bindings.
- **Rollback backoff without L2**: When L2 meta-control is disabled, `CooldownTracker` applies exponential rollback backoff after consecutive anomalies to prevent oscillation and stabilize recovery.
- **Cross-process external loop persistence (v0.8.0)**: `ExternalLoopState` attaches to `KernelSnapshot` with `#[serde(default, skip_serializing_if = "Option::is_none")]` (preserving `schema v6` compatibility) to persist `last_external_step_id`, `CooldownTracker`, and `last_checkpoint_id` across processes.
- **External audit events (v0.8.0)**: `AuditEvent` adds `ExternalStep`, `ExternalRollback`, and `ExternalStepDuplicate` variants, which are aggregated in `AuditSummary::from_records`.
- **Real L2 engine bridge (v0.8.0)**: `OmegaOrchestrator::step_l2_from_telemetry` bridges external telemetry into the real `L2MetaLayer`, populating `kl_prior_bias`, `in_fixed_point`, `lyapunov_potential`, `lyapunov_veto`, `alpha`, `beta`, and `selected_expert` in `L2PriorPayload`.
- **Non-finite telemetry guard (v0.8.0)**: `CooldownTracker::can_patch` rejects non-finite floats (`NaN` / `±inf`) at the entry boundary to prevent anomalous telemetry from corrupting policy weights.
- **CheckpointStore UUID backing (v0.9.0)**: When `autosave` and `auto_checkpoint_on_patch` are enabled, `ClosedLoopSession::step_external` automatically calls `Kernel::checkpoint` under the `Active` patch path to persist a real `CheckpointStore` snapshot, while maintaining parallel compatibility with the original `"ckpt-<step_id>"` identifier in `ExternalLoopState` (`last_checkpoint_uuid`) and `ControlDirective` (`checkpoint_uuid` / `rollback_checkpoint_uuid`).
  
- **Bounded multi-parameter policy space (v0.10.0)**: `PolicySchema` and `ParameterSpec` define a bounded multi-dimensional parameter space backed by standard-library `BTreeMap` with zero `0.x` crate exposure.
- **Cross-process parameter persistence and rollback (v0.10.0)**: `ExternalLoopState` persists `current_params` and `last_checkpoint_params` across processes for automatic parameter rollback.
- **Unified session error type (v0.10.0)**: `ClosedLoopSession` unifies its error type to `OmegaError`.
- **Pluggable StateStore trait (v0.10.0)**: `StateStore` provides a pluggable persistence abstraction with `FileStateStore` and `MemoryStateStore` implementations.

## Kernel v1 runtime contracts

[Kernel v1 runtime contracts](docs/KERNEL_V1_CONTRACTS.md) add a `no_std` + `alloc` boundary for the five lifecycle signals (`PreAct`, `PostAct`, `EpisodeFinish`, `Intervention`, and `Feedback`), the canonical `Experience<State, Action, Outcome>` fact model, and the `Memory` / `Bridge` / `Training` extension traits. The contracts are additive: the existing L0/L1/L2 runtime, `Kernel`, and Adaptive Kernel Protocol v1 remain compatible. Concrete training algorithms stay outside this crate.

[Adaptive Kernel Protocol v1](docs/ADAPTIVE_V1.md) remains the separate external-host lifecycle: observation → immutable bounded policy proposal → host execution receipt → attributed external feedback. The default is keep; shadow is non-executable, active adaptation is separately gated, hosts retain execution authority and must reconcile unknown side effects.

## Adaptive Kernel Protocol v1 (v0.16.0 - v0.17.0)

- **Protocol core (`src/adaptive/{types,state,eval}.rs`)**: `no_std` + `alloc`-compatible state machine (`AdaptiveStateMachine`) enforcing default `Keep`, non-executable `Shadow`, single pending active proposal gating, request-digest conflict rejection (`StepIdConflict`), full-snapshot application verification (`PolicySnapshotMismatch`), single-consumption feedback attribution, monotonic recovery versions, and expired tombstones. All 12 fixture cases from `docs/adaptive-v1-conformance.json` run in CI (`tests/adaptive_v1_conformance.rs`).
- **Durable session & schema v7 (`src/adaptive/session.rs`, `src/persist.rs`)**: `DurableAdaptiveSession` (`open_keep`, `open_shadow`, `open_active`) persists `AdaptivePersistedState` inside `KernelSnapshot` (`CURRENT_SCHEMA_VERSION = 7`) through any `StateStore`, rolling back in-memory state fail-closed if storage writes fail.
- **Python bindings & stabilization (`bindings/python/src/adaptive.rs`)**: Exposes `AdaptiveSession` with PEP 561 `.pyi` stubs and reference hosts (`examples/adaptive_v1_host.rs`, `examples/python/adaptive_v1_host.py`). Protocol v1 is Stable v1 ([`docs/ADAPTIVE_V1.md`](docs/ADAPTIVE_V1.md)) and remains supported alongside `V5ContractManifest` and `V6ContractManifest` in `v10.0.0`.
