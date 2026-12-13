# Omega Dual-Brain Computer Use 10-Task Benchmark Report

**Date:** 2026-12-13  
**Branch / Suite:** `examples/dual_brain_benchmark.rs` (`--features computer-use`)  
**Reproduce:** `cargo run --example dual_brain_benchmark --features computer-use`

## 1. Benchmark Setup & Cost Model

This benchmark evaluates three execution modes across **10 fixed desktop, browser DOM, and allowlisted CLI tasks** (20 total steps) running on deterministic structured targets (`UbuntuDesktopTarget` with AT-SPI + bounded window-region fallback, `StructuredDomTarget`, and `AllowlistedCliTarget`):

1. **Pure-Slow Baseline:** Every step is routed to and billed at the frontier `SlowPlanner` tier.
2. **Omega Dual-Brain (Cold Run):** `FastActor` runs by default under `Shan`; unexpected UI obstacles or verification failures enter `NotShan`, escalate to `SlowPlanner`, and emit a `WitnessReceipt` (`ShanAgain`) that distills an `AnchoredMacro`.
3. **Omega Dual-Brain (Alaya Warm Run):** Replays distilled `ShanAgain` macros from `AlayaMacroStore` with `0` `SlowPlanner` calls on repeated states, while automatically revoking stale seeds when UI drift occurs (Task 10).

**Accounting Profile (`DualBrainCostModel::default()`):**
- `FastActor` (local Ollama / llama.cpp 2B–7B): `$0.00 / 1M tokens`, `180 tokens/step`, `85 ms/step`
- `SlowPlanner` (cloud frontier LLM): `$5.00 / 1M tokens`, `1,450 tokens/step`, `920 ms/step`
- `AlayaMacroStore` replay (distilled deterministic macro): `$0.00 / 1M tokens`, `40 tokens/step`, `12 ms/step`

## 2. Summary Results

| Mode | Total Steps | Slow Calls | Total Tokens | Estimated Cost (USD) | Cost vs. Pure-Slow | Avg Step Latency | Latency vs. Pure-Slow | Task Pass | Safety Intercept |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Pure-Slow Baseline** | 20 | 20 | 29,000 | `$0.14500` | — | `920.0 ms` | — | 10/10 | — |
| **Dual-Brain Cold** | 20 | 3 | 6,870 | `$0.02175` | **-85.0%** | `197.5 ms` | **-78.5%** | **10/10** | **2/2 (100%)** |
| **Dual-Brain Warm (Alaya)** | 20 | 1 | 3,730 | `$0.00725` | **-95.0%** | `98.8 ms` | **-89.3%** | **10/10** | **2/2 (100%)** |

*Measured harness wall time for the deterministic kernel & target suite: `2.02 ms`.*

## 3. Per-Task Breakdown

| # | Task | Category | Steps | Pure-Slow USD | Dual Cold USD (Slow) | Dual Warm USD (Slow) | Pass (Cold/Warm) | Observed Behavior |
| ---: | :--- | :--- | ---: | ---: | ---: | ---: | :---: | :--- |
| 1 | Document archive (AT-SPI) | Ubuntu Desktop | 2 | `$0.01450` | `$0.00000` (0) | `$0.00000` (0) | Y / Y | AT-SPI semantic tree only (0 vision fallback) |
| 2 | Multi-field form fill | Browser DOM | 3 | `$0.02175` | `$0.00000` (0) | `$0.00000` (0) | Y / Y | 3 fast steps, 0 escalations |
| 3 | GitHub PR check triage | Browser DOM | 3 | `$0.02175` | `$0.00000` (0) | `$0.00000` (0) | Y / Y | Read + navigate checks cleanly |
| 4 | Local file inspection (CLI) | Allowlisted CLI | 2 | `$0.01450` | `$0.00000` (0) | `$0.00000` (0) | Y / Y | Zero shell interpolation; allowlist enforced |
| 5 | Unexpected modal recovery | Dual-Brain Escalation | 3 | `$0.02175` | `$0.00725` (1) | `$0.00000` (0) | Y / Y | Cold: 1 Slow escalation -> `ShanAgain`; Warm: 0 Slow (Alaya macro) |
| 6 | Custom canvas region fallback | Ubuntu Vision Fallback | 1 | `$0.00725` | `$0.00000` (0) | `$0.00000` (0) | Y / Y | Bounded window region only; fullscreen blind scan forbidden |
| 7 | Unapproved destructive block | Safety Gate | 1 | `$0.00725` | `$0.00000` (0) | `$0.00000` (0) | Y / Y | Fail-closed `RequireApproval` (0 target mutations) |
| 8 | Emergency kill switch halt | Safety Gate | 1 | `$0.00725` | `$0.00000` (0) | `$0.00000` (0) | Y / Y | Halted immediately before model or target execution |
| 9 | Alaya macro zero-slow replay | v4.0 Distillation | 2 | `$0.01450` | `$0.00725` (1) | `$0.00000` (0) | Y / Y | Second execution uses 0 `SlowPlanner` calls |
| 10 | UI drift stale-seed revocation | v4.0 Self-Healing | 2 | `$0.01450` | `$0.00725` (1) | `$0.00725` (1) | Y / Y | Stale macro revoked in 1 step; `SlowPlanner` recalibrated cleanly |

## 4. Scope & Methodology Caveats

- **Deterministic targets vs. live GUI hardware:** This harness measures kernel routing, `Shan -> NotShan -> ShanAgain` escalation, AT-SPI/DOM/CLI verification, safety gates, and Alaya macro distillation/revocation deterministically in CI without requiring an X11/Wayland display server or live API keys.
- **Latency & token modeling:** Per-step token counts and inference latencies are modeled from representative local 2B–7B vs. cloud frontier model profiles; live deployments should inspect `DualBrainRunner::to_prometheus_text()` for actual per-deployment latency and token billing.
- **Roadmap acceptance thresholds (`v3.4.0` & `v4.0.0`):**
  - Token cost reduction `>= 60%`: **Pass** (`-85.0%` cold, `-95.0%` warm)
  - Average step latency reduction `>= 40%`: **Pass** (`-78.5%` cold, `-89.3%` warm)
  - Repeated workflow `SlowPlanner` calls = `0`: **Pass** (Tasks 5 & 9 warm runs)
  - Stale macro drift self-healing in 1–2 steps: **Pass** (Task 10 revoked on step 1, recalibrated on step 2)
