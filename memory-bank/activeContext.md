# Active Context

## Source snapshot

Updated as of `2026-11-30` following the `v0.17.0` synchronized three-registry release.

- **Published release baseline:** `v0.17.0` (published and verified on GitHub Releases, crates.io, and PyPI with 18 wheels + 1 sdist).
- **On-disk schema:** `CURRENT_SCHEMA_VERSION = 7` (migrates `v0`–`v6` safely; legacy snapshots never gain active adaptation permission implicitly).
- **Release strategy:** Stay in `0.x` to polish API ergonomics, modularity, and real-world evaluations rather than rushing `v1.0.0`.

## Current implementation focus (`v0.15.0`–`v0.17.0` landed on `main`)

The `main` tree (see [CHANGELOG.md](../CHANGELOG.md)) now incorporates:

- **Adaptive Kernel Protocol v1 (`Stable v1`, Phases 0–4 complete):** `no_std` `AdaptiveStateMachine`, 12/12 JSON conformance suite (`tests/adaptive_v1_conformance.rs`), `DurableAdaptiveSession` (`open_keep`, `open_shadow`, `open_active`), schema `v6 -> v7` migration, PyO3 `AdaptiveSession` + PEP 561 `.pyi` stubs, reference Rust/Python hosts, and Phase 3 paired 30+30 seed gateway evaluation (`reports/adaptive-v1-eval-2026-11-30.md`).
- **Packaging & hygiene (`#225`, `#227`, `#229`):** Fixed PyPI sdist `benches/**/*` and PEP 561 stub inclusion, relaxed exact `=` crate pins to SemVer caret ranges, extracted `src/api_tests.rs`, removed `.cloudbase/`, and set GitHub Homepage/Topics.
- **Core platform & security:** Pluggable `File`/`Memory`/`SQLite`/`Async` stores, `BTreeMap`/`UtcTimestamp` public API, Prometheus metrics, `thumbv7em`/`wasm32` CI gates, `cargo-deny`, Dependabot, and `RUSTSEC-2026-0459` fix.

## Open engineering priorities

- Modularize large production files (`src/task.rs`, `src/main.rs`) and continue `0.x` ergonomics polish.
- Evaluate optional `sqlite` packaging ergonomics alongside system SQLite `>= 3.54.0`.
- Expand Adaptive v1 Phase 3 evaluations to real external production-like workloads beyond simulated fixtures.
