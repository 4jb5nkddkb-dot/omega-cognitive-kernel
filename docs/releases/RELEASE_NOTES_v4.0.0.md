# Omega Cognitive Kernel `v4.0.0` Release Notes

**Release date:** 2026-12-13

## Highlights

`v4.0.0` completes the **Dual-Brain Computer Use** milestone (`v3.3.0 -> v3.4.0 -> v4.0.0`), pairing a low-latency local small model (`FastActor`, System 1) with a frontier reasoning model (`SlowPlanner`, System 2) behind the deterministic `Shan -> NotShan -> ShanAgain` cognitive kernel, fail-closed safety gates, and **Alaya Skill Distillation**.

### What's New

- **Three-Stage Cognitive Triad & Durable Witness Persistence (`#415`, `#416`, `#417`):**
  - Expanded `HealthRegime` in `src/l0/attribution.rs` (`no_std + alloc`) to `Shan | NotShan | ShanAgain` with `WitnessReceipt`.
  - Wired `AdaptiveGuard` and `ScopedAdaptiveGuard` to record witness receipts, prefer verified `ShanAgain` anchor parameters during recovery, export Prometheus witness counters, and persist witness anchors/history across restarts in `AdaptivePersistedState` (schema v7 backward-compatible) with fail-closed validation.
- **Dual-Brain Routing Protocol & Four-Tier Risk Matrix (`#418`, `#419`, `#420`, `#421`):**
  - Added `src/dual_brain.rs` (`no_std + alloc`) defining `FastActor`, `SlowPlanner`, `ScreenAnchor`, `ComputerAction`, four-tier `ActionRiskTier` (`Read`, `ClickSafe`, `Input`, `Destructive`), `ActionVerification`, and `DualBrainRouter`.
  - Added the optional `computer-use` feature (`src/computer_use.rs`) with `FileKillSwitch`, `StructuredDomTarget`, `AllowlistedCliTarget` (no shell interpolation), `ProviderFastActor<P>`, `ProviderSlowPlanner<P>`, `DualBrainCostModel`, append-only JSONL step traces, and Prometheus observability.
- **Ubuntu AT-SPI Semantic Tree, Bounded Vision Fallback & 10-Task Benchmark (`#423`):**
  - Added `UbuntuDesktopTarget` (`src/computer_use_desktop.rs`) enforcing AT-SPI semantic-tree-first inspection and bounded window-region visual fallback only when AT-SPI is empty (rejecting out-of-window and fullscreen blind scans fail-closed).
  - Published reproducible 10-task benchmark (`examples/dual_brain_benchmark.rs`, `reports/dual-brain-computer-use-benchmark.md`): `-85.0%` token cost / `-78.5%` avg step latency on cold runs and `-95.0%` cost / `-89.3%` latency on Alaya warm runs, with `10/10` pass rate and `100%` safety gate interception.
- **Alaya Action Distillation & Stale-Seed Auto-Revocation (`#422`):**
  - Added `AnchoredMacro` and `AlayaMacroStore` (`no_std + alloc`): distills verified `NotShan -> ShanAgain` recoveries into reusable macros (forbidding `Destructive` steps fail-closed), replays repeated tasks with `0` `SlowPlanner` calls, and automatically revokes stale seeds upon UI drift.
- **Python Control Plane & Computer Use Security Audit (`#424`):**
  - Exposed thread-safe `DualBrainController` in `bindings/python` with synced `.pyi` stubs covering routing, verification, Alaya macro replay/revocation, kill switch, stats, and Prometheus metrics.
  - Added Section 5 to `SECURITY_BOUNDARIES.md` codifying Dual-Brain Computer Use security red lines.
