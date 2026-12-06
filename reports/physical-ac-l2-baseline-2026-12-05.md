# Physical Window-AC Thermal Baseline & Calibrated L0/L2 Evaluation (Phase 1)

- **Date:** 2026-12-05
- **Kernel Version:** `v1.8.0`
- **Raw Dataset:** [midea-window-ac-13h-baseline-2026-12-05.csv](data/midea-window-ac-13h-baseline-2026-12-05.csv)
- **Dataset SHA-256:** `b2e223f37e41581e513ac2805dec0326b1af183497be530f241eac2371a8bcbf`
- **Reproduce Command:** `python3 examples/python/ac_l2_thermal_eval.py`

## 1. Real Hardware Baseline (13.06 Hours, Shadow Mode)

Collected from a residential Midea-platform V3 window air conditioner over local LAN (port `6444`, zero cloud runtime) using a 20-second keep-alive heartbeat and `omega-cognitive-kernel` in read-only `Shadow` mode:

- **Samples & Reliability:** `2,323` continuous readings across `13.06` hours (`2026-12-04 22:59:30` to `2026-12-05 12:03:04`), median interval `20.0 s`, max interval `26.0 s`, **0 Wi-Fi dropouts** (>2 min).
- **Measured Stock ECO Oscillation:** `27` full compressor sawtooth cycles (median period `24.1 min`; `2.75 cycles/hr` overnight `01:00–05:00`, `2.00 cycles/hr` morning `08:00–11:30`).
- **Measured Thermal Rates:** Cooling rate `~ -0.39 °C/min`, idle warming rate `~ +0.44 °C/min`, `0.5 °C` sensor quantization, and persistent evaporator-coil lag causing **`2.5–3.0 °C` overcooling below setpoint** (`17.5–21.5 °C` overnight at `20.0 °C` setpoint; `18.0–23.0 °C` morning at `21.0 °C` setpoint).

## 2. Calibrated L0 vs. L0+L2 Benchmark

Using a thermal plant calibrated to the measured room dynamics plus diurnal ambient warming and two injected `+3.0 °C` 3-minute sensor glitches:

| Controller | Temp Std Dev | Peak-to-Peak | Max Overcooling | Within `±0.5 °C` | Duty Cycle | False Glitch Triggers |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| Real CSV (Measured Stock ECO) | `0.98 °C` | `6.00 °C` | `3.00 °C` | `54.0%` | n/a | n/a |
| Calibrated Stock ECO | `0.86 °C` | `2.83 °C` | `1.64 °C` | `30.5%` | `49.8%` | `1` |
| Omega L0 Only (`α-β` + `AttributionTracker`) | `0.38 °C` | `1.33 °C` | `0.64 °C` | `79.2%` | `48.2%` | `0` |
| Omega L0 + L2 (Smith Predictor + Signed CUSUM + RLS) | `0.16 °C` | `0.68 °C` | `0.16 °C` | `99.9%` | `47.3%` | `0` |

## 3. Key Scientific Takeaway on L2

Prior stationary synthetic benchmarks showed no consistent gain from L2 modulation over L0 because actions had immediate feedback and stationary dynamics. On a physical thermal loop with **evaporator-coil inertia lag** and **non-stationary diurnal drift**, L2's slow-timescale adaptation (signed CUSUM + 2-parameter RLS adjusting Smith Predictor shutoff lead) cuts residual temperature standard deviation by **58%** relative to L0-only (`0.38 °C -> 0.16 °C`) while maintaining **0** false triggers on sensor glitches.

## 4. Phase 2 (Pending Real Active Hardware Run)

Phase 2 will append overnight real-hardware `Active` mode telemetry (bounded setpoint modulation within `[19.0 °C, 23.5 °C]`, `min_cmd_interval = 180 s`, silent `prompt_tone = False`) to validate the simulated Before vs. After gain directly on the physical AC unit.
