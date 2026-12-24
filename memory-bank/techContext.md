# Technical Context

## Toolchain and crate surface

The crate targets Rust 2021 with `rust-version = "1.89"` for core/non-GUI targets and Rust `1.95` for the optional `gui` feature (earlier `v0.14.x` releases supported Rust `1.74`). `src/lib.rs` remains `no_std`-capable through `#![cfg_attr(not(feature = "std"), no_std)]` and always imports `alloc`. Standard-library modules such as API, audit, checkpoint, config, persistence, runtime, and task are feature-gated.

The public crate re-exports `Kernel`, `KernelStatus`, `RunReport`, trajectory replay types, audit types, configuration types, `KernelSnapshot`, `OmegaOrchestrator`, core domain types, and adapter traits. The library generates process-local UUIDs from an atomic sequence; under non-`std`, time falls back to the Unix epoch string.

## Feature model

The default features are `std`, `cli`, `ureq`, and `toml`. `gui` enables eframe/egui/rfd; `async` enables Tokio, futures, and reqwest; `sqlite` enables optional `SqliteStateStore`; `runtime` enables the autonomous agent runtime (`src/runtime/`); `wasm` enables getrandom JavaScript support; `msrv` provides a focused standard-library subset for minimum-toolchain CI; and `docsrs` enables documentation attributes.

## Module map

`src/api/` owns the product-facing generic `Kernel`, default construction, configuration application, step/run/status, snapshot conversion, save/load, checkpoint/rollback, event hooks, audit access, trajectory replay, and `ClosedLoopKernel` / `ClosedLoopSession`. `src/orchestrator.rs` composes the three layers.

`src/types.rs` defines `Observation`, `Prediction`, `Intent`, `Action`, `Trajectory`, `RuleEffect`, `CognitivePatch`, `MetaMetrics`, and `SystemState`. `src/l0/` defines `Observer`, `Predictor`, `DecisionMaker`, `Executor`, and `L0WorldLayer`. `src/l1/` defines the abstraction/reflector/sandbox/store patch path. `src/l2/` defines monitor, detector, fixed-point scorer, `L2Policy` intervention, and consequence handling. `src/memory/` defines case, strategy, CAS, and facade state.

`src/runtime/` implements the autonomous agent runtime (`runner/`, `mcp_client/`, `memory_store/`, `provider.rs`, `sensors.rs`, `approvals.rs`, `metacognition.rs`, `queue.rs`, `sqlite_queue.rs`, `trace.rs`, `bus.rs`, `risk.rs`, `reflection.rs`), while `src/cli/` implements the CLI subcommands (`daemon` / `runtime/`, `init.rs`, `top.rs`, `mcp.rs`, `mcp_proxy/`, `mcp_view.rs`, `mcp_policy.rs`, `mcp_auth.rs`, `mcp_tenant.rs`, `benchmark_commands.rs`, `mcp_commands.rs`).

The workspace also separates `crates/omega-core` (`omega-cognitive-core`, `no_std + alloc` contracts/crypto/anti-drift), `crates/omega-agent` (`omega-cognitive-agent`, `PlanGraph`/`AutonomyPolicy`/`ReasoningRouter`/`WorldState`/`HybridMemoryStore`/`ToolRegistry`/`CollabHub`), and `crates/omega-cli` (`omega-cognitive-cli`, `omega-agent` binary); legacy unwired orphan modules (`body/`, `goals/`, `planning/`, `reactor/`) were removed in `v5.0`.

`src/persist/` (`src/persist/mod.rs`) exposes synchronous and asynchronous fenced-persistence capability declarations. Both trait defaults are `false`; built-in File, Memory, SQLite, and async adapter implementations explicitly advertise support. HA attachment through `ScopedAdaptiveGuard::try_with_lease` validates all registered stores before consulting lease state; initial bounds for HA scopes require a verified lease and are persisted only after installing its fencing epoch. Each HA commit revalidates the active lease and matching epoch, including public mutators on the mutable guard returned by `register`; stale direct calls fail closed and do not reacquire leadership. The source-compatible `with_lease` entry point records a sticky error and fails closed on later writes when validation fails.

## On-disk artifacts

The default state file is `.omega/state.json`. Audit and trajectory files are placed beside it as `audit.jsonl` and `trajectory.jsonl`; checkpoint snapshots are stored under a sibling `checkpoints/` directory. The state schema is `CURRENT_SCHEMA_VERSION = 7` (migrates `v0`–`v6` safely, including Adaptive Kernel Protocol v1 state) and includes total steps, biases, constraints, CAS metrics, `RuleEffect`, cases, strategies, active modules, patch history, L1 state, the resident L2 controller, bounded Meta-Cache, online Dayan residual, validated pending/applied policy snapshots, UCB explanations, and a per-instance case-replay cursor.

`KernelSnapshot::load_from` deserializes and migrates older versions through v7. Missing legacy L2 permissions default to `false`; malformed or noncommitted policy snapshots fail closed to `KEEP_L0`. A newer unsupported schema is rejected. `save_to` writes pretty JSON to a synced same-directory temporary file and atomically renames it.

## Configuration defaults

`KernelConfig` defaults to `.omega/state.json`, autosave/checkpoint/trajectory dumping enabled, error threshold `0.30`, minimum patch interval `3`, `max_risk = 0.65`, `self_modify_enabled = false`, and `l2.enabled = true`. Intervention policy defaults to exploration mode, maximum level `SuggestAlternative`, friction threshold `2`, and escalation auditing enabled; strict mode caps effective escalation at `RefuseToDecide` for higher requested levels.

## Verification entry points

The source contains unit tests in the implementation modules and integration tests in `tests/`. Relevant regression names cover L0/L1/L2 orchestration, patch cooldown, rule preference, fixed-point behavior, event hooks, schema round trips/migration, atomic replacement, audit polling, and configuration policy. The repository also provides `scripts/test-no-std.sh` and `scripts/test-wasm-runtime.sh`.
