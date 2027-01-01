# Dual-Brain Benchmark (reproducible, offline)

This document is the canonical home for the dual-brain benchmark numbers previously shown on the README homepage. Keeping them here makes the reproduction command, the modeled assumptions, and the limits of the evidence reviewable in one place.

## Reproduce

```bash
cargo run --locked --release --features computer-use --example dual_brain_benchmark
```

Source: `examples/dual_brain_benchmark.rs` (10 tasks / 20 steps, scripted executor, in-memory backend).

## Modeled assumptions (read before citing)

The example is a **deterministic offline simulation**. Its numbers are model estimates, not measurements of real LLM traffic:

- Fast step: 85 ms; slow step: 920 ms; macro replay: 12 ms (fixed constants in the example).
- Fast model cost: $0 per million tokens; slow model cost: $5 per million tokens (fixed constants in the example).
- 10 tasks / 20 steps only. Wall-clock runtime of the simulator itself (single-digit milliseconds) is not a latency result.

## Results (v4.4.0-era engine, reproducible on current code)

| Mode | Slow-planner calls | Modeled cost (USD) | Modeled latency |
| :--- | ---: | ---: | ---: |
| Pure-slow baseline | 20 | $0.14500 | 920.0 ms/step |
| Dual-brain (cold) | 3 (-85%) | $0.02175 | 197.5 ms/step |
| Dual-brain (warm / Alaya) | 1 (-95%) | $0.00725 | 98.8 ms/step |

Pass rate 10/10 and destructive/kill-switch blocking 2/2 in this scripted scenario.

## What this does not prove

- It does not demonstrate savings on real model traffic, real UI automation, or production workloads.
- The `/sandbox` selection-gate scores previously shown on the homepage (93.59 -> 99.07) were not re-verified and are not claimed here.
- For evidence about the ordinary L2 bandit, see the honest negative result in [`L2_BENCHMARK.md`](L2_BENCHMARK.md) and `ROADMAP.md` ("Known baseline gaps"): the 2026-11-26 experiments did not meet the preregistered reward criterion.

Treat these numbers as a reproducible mechanics demo of the dual-brain routing logic, not as cost/latency evidence for production.
