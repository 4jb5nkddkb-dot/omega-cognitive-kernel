# L0 Closed-Loop Fault-Injection Evaluation (v1.6.0)

- **Date:** 2026-12-03
- **Base commit:** `e289df3` (`v1.6.0`)
- **Command:** `cargo run --locked --example l0_closed_loop_eval`
- **Stdout SHA-256:** `7e787c313ed1aa3b2d510de0afb23a9751661fae0a3b6c72e39aa7f9361d7bfd`

## Experimental Design

Each arm runs **5 deterministic seeds** (`7, 19, 42, 101, 2026`) over a **40-step horizon** under a blindly confident predictor (`uncertainty = 0.08`, predicting `latency = 1.0`) across four sequential regimes:

1. **Steps 0–9 (Healthy):** High sensor confidence (`0.95`), actual latency `1.0`.
2. **Steps 10–17 (Sensor Fault Burst):** Low sensor confidence (`0.20`) with noisy sensor readings, while actual execution latency stays healthy (`1.05`).
3. **Steps 18–29 (Model Drift):** High sensor confidence (`0.95`), actual execution latency degrades with excess concurrency (`1.0 + max(concurrency - 2.0, 0) * 1.25`).
4. **Steps 30–39 (Recovery):** Actual latency returns to `1.0`.

Three arms are compared:
- **Arm A (Legacy):** Non-numeric outcomes (`uncertainty + action_penalty` fallback only), no gate, no adaptive bridge.
- **Arm B (Residual + Gate):** Numeric outcomes fused via `compute_prediction_residual`, guarded by `L0GateConfig` (`max_apply_error = 0.40`).
- **Arm C (Full v1.6.0):** Numeric outcomes + `L0GateConfig` + `AttributionTracker` (`Sensor`/`Model`/`Input`, `Shan`/`NotShan`) + `L0AdaptiveBridge` in `Active` mode with `ParameterBound { min: 2.0, max: 16.0, max_step_delta: 2.0 }`.

## Measured Results

| Arm | Seeds | Mean Error | Drift Mean Error | Drift Memory Pollutions | False Sensor Adaptations | Model Adaptations | Final Concurrency |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| A: Legacy (no numeric residual, no gate) | 5 | 0.0600 | 0.0600 | 0 | 0 | 0 | 10.00 |
| B: Real Residual + Two-Stage Gate | 5 | 0.2271 | 0.6404 | 0 | 0 | 0 | 10.00 |
| C: Full v1.6.0 (Residual + Gate + AttributionBridge) | 5 | 0.1553 | 0.4011 | 0 | 0 | 25 | 2.53 |

## Takeaways

1. **Blind-confidence detection (Arm A vs. Arm B):** Arm A masks severe latency drift (`11.0` vs predicted `1.0`) behind a flat `0.0600` reported error. Arm B exposes the real drift residual (`0.6404` drift mean error) and blocks all high-error memory writes (`0` drift memory pollutions).
2. **Sensor-fault immunity (Arm C):** Across 40 total sensor-fault steps (8 steps × 5 seeds), `AttributionTracker` attributes degraded confidence to `ErrorAttribution::Sensor`, resulting in **0 false sensor adaptations**.
3. **Bounded closed-loop recovery (Arm B vs. Arm C):** Under real `Model` drift, `L0AdaptiveBridge` tightens `max_concurrency` smoothly from `10.00` down to `2.53` within `ParameterBound` step limits, reducing **Drift Mean Error by 37.4%** (`0.6404 → 0.4011`) and **Overall Mean Error by 31.6%** (`0.2271 → 0.1553`) with **0** drift memory pollutions.

## Scope & Limitations

This benchmark is a synthetic, deterministic fault-injection harness designed to verify mechanism behavior (blind-confidence detection, stop-loss memory protection, sensor-fault immunity, and bounded parameter tightening). It is not a claim of universal performance gain on arbitrary real-world workloads; production hosts should still validate in `Shadow` mode before enabling `Active` adaptation.
