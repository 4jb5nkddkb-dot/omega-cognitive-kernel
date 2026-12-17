# Adaptive Kernel Protocol v1 — Phase 4 Stabilization Review

Date: 2026-11-30

Baseline: `main` (`v0.16.0` + `#234`), `KernelSnapshot` schema `v7`

## 1. Compatibility & Evidence Gate Audit

| Gate | Scope Audited | Status | Evidence |
| :--- | :--- | :--- | :--- |
| **Rust API & Portability** | `src/adaptive/` (`types`, `state`, `session`, `eval`), `no_std` + `alloc`, `BTreeMap`-only public signatures, `#[non_exhaustive]` on evolving enums/output structs, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]` | **Pass** | `#230`, `#231`, `#232`, `#234`; `no_std` / `wasm32` / MSRV 1.89 CI green |
| **Conformance Contract** | All 12 fixture cases in `docs/adaptive-v1-conformance.json` (idempotency, conflict rejection, shadow non-execution, single pending active, full-snapshot verification, unknown outcome reconciliation, monotonic recovery, legacy permission isolation, journal reconciliation, expired tombstones) | **Pass** | `tests/adaptive_v1_conformance.rs` (13/13 tests in CI) |
| **Schema & Fail-Closed Persistence** | `KernelSnapshot` schema `v6 -> v7` migration (`adaptive_state`), `v0`–`v6` + `v0.10.0` snapshot compatibility, injected `StateStore` write failure rollback, legacy snapshots refused active permission | **Pass** | `tests/adaptive_v1_shadow_persistence.rs`, `tests/adaptive_v1_active_integration.rs`, `tests/untrusted_inputs_and_compat.rs` |
| **Python Parity & Distribution** | PyO3 `AdaptiveSession` (`open_keep`, `open_shadow`, `open_active`, context manager, `str \| PathLike`), PEP 561 `.pyi`/`py.typed`, runnable Rust & Python reference hosts, 18-wheel + sdist PyPI pipeline | **Pass** | `bindings/python/src/adaptive.rs`, `examples/adaptive_v1_host.rs`, `examples/python/adaptive_v1_host.py`, live `v0.16.0` on PyPI/crates.io/GitHub Releases |
| **Controlled External Evaluation** | Preregistered 30 Discovery + 30 Validation paired-seed `Shadow` vs `Active` gateway workload (`stable`, `regime_shift`, `noisy`, 12,960 decisions) | **Pass (scoped)** | [`reports/adaptive-v1-eval-2026-11-30.md`](../../reports/adaptive-v1-eval-2026-11-30.md) (`overall_passed=true`, explicitly scoped to simulated gateway workload; separate from L2 UCB findings) |

## 2. Decoupled Versioning Decision

Per [`docs/ADAPTIVE_V1.md`](../ADAPTIVE_V1.md) Section 7 (Phase 4), protocol stability and crate `1.0.0` are decoupled decisions:

1. **Adaptive Kernel Protocol v1 — Promoted to Stable v1 (additive evolution):**
   - The external adaptation contract (`propose`, `acknowledge_applied`, `feedback`, `recommend_recovery`, `Keep` default, `Shadow` non-executable, explicit `Active` full snapshots, schema `v7`) meets all Phase 0–3 mechanism, persistence, Python parity, and scoped evaluation gates.
   - Future v1 changes must remain strictly additive and preserve `Keep`-by-default and legacy-snapshot isolation invariants.
2. **Crate & Python Package Line — Remain in `0.x` (`v0.16.x` / `v0.17.0`):**
   - The `omega-cognitive-kernel` Rust crate and Python package **intentionally stay in `0.x`** rather than rushing `v1.0.0`.
   - Remaining `0.x` polishing priorities before any future `1.0` discussion include modularizing `src/task.rs` and `src/main.rs`, improving optional `sqlite` packaging ergonomics, and collecting external production workload benchmarks beyond simulated fixtures.
