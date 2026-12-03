# Omega Cognitive Kernel v1.6.0

This minor release strengthens the `no_std` L0 closed-loop core with real prediction-vs-observation residual computation, two-stage `Apply`/`Hold`/`Escalate` stop-loss gating, deterministic `Sensor`/`Model`/`Input` error attribution with `Shan`/`NotShan` hysteresis, and a decoupled `L0AdaptiveBridge` to `AdaptiveStateMachine`.

## Highlights

- **Real L0 Prediction Residuals (`#266`):** Adds `no_std` `PredictionResidual` (`rmse`, `mae`, `matched_dims`, `normalized()`) and `compute_prediction_residual` in `src/l0/mod.rs`. `L0WorldLayer::compute_errors` fuses real residuals with uncertainty so blindly confident predictors cannot mask large outcome divergence, while preserving smooth fallback for non-numeric simulation outcomes and adding opt-in `L0WorldLayer::step_with_post_observe`.
- **Two-Stage `Apply` / `Hold` / `Escalate` Gate (`#267`):** Adds `no_std` `L0GateDecision`, `L0GateConfig` (`src/l0/gate.rs`), and `L0WorldLayer::step_with_gate`. Pre-execute `Hold`/`Escalate` skips execution and step-journal hooks cleanly; post-execute `Hold`/`Escalate` skips `Learner::update` so anomalous error spikes do not pollute case memory or strategy weights.
- **Error Attribution, `Shan`/`NotShan` Hysteresis & `L0AdaptiveBridge` (`#268`):** Adds `no_std` `ErrorAttribution` (`None`, `Sensor`, `Model`, `Input`), `HealthRegime` (`Shan`, `NotShan`), and `AttributionTracker` (`src/l0/attribution.rs`), paired with `L0AdaptiveBridge` (`src/adaptive/bridge.rs`) that settles pending active proposals first, defaults to safe `Shadow`, and adapts `ParameterBound`-clamped parameters only on `Model` drift in `NotShan` (ignoring `Sensor`/`Input` faults).
- **Faster Native Wheel CI (`979c353`):** Splits Windows and macOS native wheel jobs and tests boundary CPython versions on PRs while retaining the full 3.10–3.15 matrix on `main` and PyPI releases.

## Validation

- Rust package version: `1.6.0`
- Python package version: `1.6.0`
- Rust MSRV: `1.89` (optional `gui` feature validated on Rust `1.95`)
- Python requirement: `>=3.10`
- `cargo fmt --all -- --check`
- `cargo metadata --locked --format-version 1`
- `cargo metadata --manifest-path bindings/python/Cargo.toml --locked --format-version 1`
- `python3 scripts/check-release-version.py v1.6.0`
- `python3 scripts/test-python-release-workflow.py`

## Distribution

- Rust crate: `omega-cognitive-kernel` (`1.6.0` on crates.io)
- Python package: `omega-cognitive-kernel` (`1.6.0` on PyPI, Linux/Windows/macOS wheels for CPython 3.10–3.15 + sdist with PEP 561 stubs)
- GitHub Releases: prebuilt Linux and Windows CLI/dashboard binaries attached to `v1.6.0`
