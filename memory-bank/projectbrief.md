# Project Brief: Omega Cognitive Kernel

## What the repository implements

Omega Cognitive Kernel is a Rust workspace and CLI/Python runtime for online strategy adaptation without model-weight updates, combined with the `v6.0.0` Bounded Autonomous Agent engine (`omega-cognitive-core`, `omega-cognitive-agent`, `omega-cognitive-cli` / `omega-agent`) and the Omega Agent Runtime (`omega-kernel`) for guarded autonomous execution, MCP tool governance, and causal observability. The public `Kernel<O, D, E>` type injects an `Observer`, a `DecisionMaker`, and an `Executor`, while the predictor remains `ModelBasedPredictor`. The default concrete kernel uses `MultiModalObserver`, `ConstrainedDecisionMaker`, and `SandboxedExecutor`; `BanditKernel` substitutes the UCB decision maker.

The implementation changes a bounded `RuleEffect`, not executable source code. `RuleEffect` contains `error_damping`, action-name preferences, `min_uncertainty`, `explore_bonus`, and `risk_tolerance`. Its sanitizer clamps values and removes unknown action names; the allowed actions are `noop`, `observe`, `explore`, `exploit`, and `stabilize`.

## Runtime objective

For each high-level goal, the runtime should observe the world, retrieve relevant memory, predict, choose a constrained action, execute it, calculate prediction error, learn from the trajectory, optionally accept an L1 patch, and let L2 evaluate whether a meta-level modulation is justified. All meaningful transitions should be persisted or exposed through the audit stream.

```text
Kernel::step(goal)
  -> OmegaOrchestrator::run_once
     -> L0WorldLayer::step
        observe -> memory.retrieve -> predict -> decide -> execute
        -> compute_errors -> Learner::update
     -> L1CognitiveLayer::process
     -> L2MetaLayer::step
  -> audit events -> trajectory.jsonl -> autosave state.json
```

## Explicit safety boundaries

L1 is the discrete patch channel and is disabled by default through `self_modify_enabled = false`. L1 must distill a trajectory, reflect a candidate patch, sanitize its `RuleEffect`, validate it through `CodeSandbox`, and only then update the active effect and versioned store. A cooldown counter limits immediate repatching.

L2 is independent and enabled by default for new kernels. It monitors metrics even when disabled. A validated commit queues an `L2Policy` expert/KL prior for a subsequent L0 decision; it does not bypass L0 dwell/margin/safety checks. Negative consequence feedback can restore the saved pre-commit effect. Legacy snapshots without an explicit L2 permission remain disabled after migration.

At the agent-runtime layer (`src/runtime/`), `McpToolAggregator`, three-tier risk classification, HITL `ApprovalStore`, `PositiveCharter`, and `SelfModel` enforce least-privilege tool execution, anti-self-modification, and fail-closed persistence.

## Repository structure

The repository is a 4-crate Cargo workspace: `crates/omega-core` (`omega-cognitive-core`, `no_std + alloc` contracts/crypto/anti-drift core), `crates/omega-agent` (`omega-cognitive-agent`, `v6.0` Bounded Autonomous Agent engine), `crates/omega-cli` (`omega-cognitive-cli`, `omega-agent` CLI), and the root facade crate `omega-cognitive-kernel` (`src/`). Under `src/`, `src/l0`, `src/l1`, `src/l2`, `src/memory`, `src/api/`, `src/persist/`, `src/ha/lease/`, `src/runtime/`, and `src/cli/` provide the L0/L1/L2 kernel, `AdaptiveGuard`, daemon runtime, MCP proxy/view, dual-brain runner, and `omega-kernel` CLI.

The repository also includes Python bindings under `bindings/python` (`AgentRuntimeV6`, `AdaptiveGuard`, `RuntimeController`, `DualBrainController`, `Kernel`), examples under `examples/`, integration tests under `tests/`, portability probes under `portable/`, and operator/product documentation under `docs/`.

## Baseline captured from source

Synced to `v6.0.0` (Rust 2021, workspace core MSRV `1.89`, optional GUI MSRV `1.95`, dual-licensed `MIT OR Apache-2.0`). `CURRENT_SCHEMA_VERSION` is `7`; the default state path is `.omega/state.json`.
