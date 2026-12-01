# Progress

## Milestone progress (as of 2026-11-30)

| Milestone | Status | Scope & Notes |
| --- | --- | --- |
| `v0.10.0`–`v0.15.0` | Published | Pluggable storage, `Kernel` encapsulation, `UtcTimestamp`/`BTreeMap`, `missing_docs` + doctests, PEP 561 stubs, Prometheus metrics, `thumbv7em`/`wasm32` gates, `cargo-deny` + `RUSTSEC-2026-0459` fix. |
| `v0.15.1`–`v0.15.2` (`#225`–`#228`) | Published | Fixed PyPI sdist `benches/**/*` and root-level PEP 561 `.pyi`/`py.typed` packaging; aligned GitHub Releases, crates.io, and PyPI. |
| `v0.16.0` (`#229`–`#233`) | Published | Relaxed `Cargo.toml` exact `=` pins, extracted `src/api_tests.rs`, and shipped Adaptive Kernel Protocol v1 Phases 0–2 (`src/adaptive/`, schema `v7`, PyO3 `AdaptiveSession`, reference hosts). |
| `v0.17.0` (`#234`–`#236`) | Published | Shipped Adaptive Kernel Protocol v1 Phase 3 (30+30 paired-seed `Shadow` vs `Active` gateway evaluation, `reports/adaptive-v1-eval-2026-11-30.md`) and Phase 4 stabilization review (`docs/ADAPTIVE_V1_STABILIZATION_REVIEW.md`: Stable v1 protocol, `0.x` crate). |

## Next steps

1. **Modularity & `0.x` polish:** Split `src/task.rs` and `src/main.rs` into focused submodules and review optional `sqlite` ergonomics.
2. **Real-world external evaluations:** Run paired `Shadow` vs `Active` evaluations against real external service/agent workloads.
3. **Keep `0.x` gates green:** Maintain all 34 CI checks (`std`, `no_std`, `wasm32`, `gui`, SQLite, `cargo-deny`, CPython 3.10–3.15).
