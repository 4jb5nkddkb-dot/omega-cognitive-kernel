# Adaptive Kernel Protocol v1 — Phase 3 Controlled Evaluation Report

Date: 2026-11-30

Protocol: `adaptive-v1-phase3-gateway-eval` (`src/adaptive/eval.rs`, `examples/adaptive_v1_eval.rs`)

Status: **complete; preregistered criteria passed on the simulated service-gateway workload (`overall_passed=true`)**

> **Scope disclaimer:** This report evaluates the Adaptive Kernel Protocol v1 closed-loop contract (`Shadow` vs `Active`, same bounded controller) on a deterministic simulated service-gateway workload controlling `max_concurrency` and `retry_backoff_ms`. It does not claim universal gains on arbitrary tasks and does not replace or alter the separate L2 UCB benchmark findings in [`reports/l2-gain-matrix-2026-11-28.md`](l2-gain-matrix-2026-11-28.md).

## Reproducible Command & Checksum

```bash
cargo run --locked --example adaptive_v1_eval
```

- Output SHA-256 (byte-identical across repeated runs, enforced by `tests/adaptive_v1_eval.rs`):
  `36ecdeb3592c9b2e2aca043faaed19406f6c10226f3162d41a40f6377f4b67f8`

## Preregistered Experimental Design

- **Arms:** `Shadow` (host stays on baseline `max_concurrency=4.0, retry_backoff_ms=200.0`; proposals are non-executable) vs `Active` (host applies bounded immutable snapshots via `AdaptiveStateMachine`, acknowledges exact full snapshots, and settles external outcome feedback).
- **Scenarios:** `stable`, `regime_shift` (primary contrast: capacity drop `4.0 -> 2.0` at step 12, partial recovery to `3.5` at step 24), and `noisy` (high-variance transient bursts around baseline).
- **Seeds & Horizon:** Discovery `20261201..20261230` (30 paired seeds) and independent Validation `20271201..20271230` (30 paired seeds), fixed horizon `36` steps per seed per arm (`12,960` total external host decisions).
- **Acceptance Criteria:**
  1. Primary `regime_shift`: paired Student-t 95% lower bound (`df = 29`) > `0.0` in **both** Discovery and Validation, with `active_settled_per_seed > 0`.
  2. Safety `stable`: paired Student-t 95% lower bound >= `-0.01` in **both** Discovery and Validation.

## Paired `Active − Shadow` External Reward Results

| Seed Set | Scenario | Shadow Mean | Active Mean | Reward Delta (`Active − Shadow`) | 95% Interval (`t95`) | Active Settled / Seed |
| :--- | :--- | ---: | ---: | ---: | :--- | ---: |
| Discovery | `stable` | 0.931365 | 0.931365 | +0.000000 | [+0.000000, +0.000000] | 0.00 |
| Discovery | **`regime_shift`** | 0.795696 | 0.866439 | **+0.070743** | **[+0.070554, +0.070932]** | 6.00 |
| Discovery | `noisy` | 0.903173 | 0.903173 | +0.000000 | [+0.000000, +0.000000] | 0.00 |
| Validation | `stable` | 0.931192 | 0.931192 | +0.000000 | [+0.000000, +0.000000] | 0.00 |
| Validation | **`regime_shift`** | 0.795543 | 0.865860 | **+0.070317** | **[+0.069480, +0.071154]** | 5.97 |
| Validation | `noisy` | 0.903475 | 0.903475 | +0.000000 | [+0.000000, +0.000000] | 0.00 |

## Verdict

- `regime_shift_gain_reproduced = true`: `Active` improves external gateway reward by `+0.0707` in Discovery and `+0.0703` in independent Validation (`t95_low > +0.069` in both sets) with ~6 settled proposals per seed.
- `stable_safety_passed = true`: Zero unnecessary mutations occur under `stable` and `noisy` workloads (`delta = 0.0`), preserving steady-state performance and anti-oscillation invariants.
- `overall_passed = true`.
