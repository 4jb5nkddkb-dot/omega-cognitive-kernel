# Active Context

## Source snapshot

Updated as of `2026-11-30` on branch `docs/v0.15.0-full-docs-and-memory-sync`.

- **Published release baseline:** `v0.10.0` (published on GitHub Releases, crates.io, and PyPI).
- **Current `main` branch status:** All `v0.11.0`–`v0.15.0` changes (PRs `#153`–`#201`) are merged into `main`, awaiting an on-demand `0.x` release cut.
- **Release strategy:** Continue iterating and polishing in the `0.x` series rather than rushing a major-version transition.

## Current implementation focus (`v0.11.0`–`v0.15.0` landed on `main`)

The `main` tree (see [CHANGELOG.md](../CHANGELOG.md)) now incorporates:

- **Pluggable persistence & async storage:** Pluggable `File`, `Memory`, `SQLite`, and `Async` storage backends for kernel state, audit logs, and trajectories.
- **Kernel encapsulation & clean public surface:** Full `Kernel` encapsulation with `UtcTimestamp` and `BTreeMap` exposed on the public API surface.
- **Documentation & doctest enforcement:** `missing_docs` coverage across public items alongside runnable Rust doctests.
- **Python bindings polish:** PEP 561 type stubs (`py.typed` / `.pyi`) and Python context manager support.
- **Observability & soak testing:** Prometheus metrics export and 10,000-step timed soak testing.
- **Cross-target CI gates:** Automated CI verification gates for `thumbv7em` and `wasm32` targets.
- **Dependency slimming & `cli` split:** Workspace/crate dependency reduction and separation of the `cli` target.
- **Supply-chain & security hardening:** `cargo-deny` policy checks, Dependabot automation, and resolution of `RUSTSEC-2026-0459`.

## Active code path to keep stable

For changes affecting behavior, start at `Kernel::step` in `src/api.rs` and follow the storage/audit/trajectory pipeline and Python binding boundaries. Maintain compatibility across pluggable storage backends (`File`, `Memory`, `SQLite`, `Async`), `UtcTimestamp`/`BTreeMap` public types, and `thumbv7em`/`wasm32` feature gates.

## Open engineering priorities

- **Adaptive protocol design:** `docs/ADAPTIVE_V1.md` now proposes an observation → policy proposal → host execution receipt → attributed feedback lifecycle. This is unimplemented. Preserve keep defaults, non-executable shadow proposals, existing layer gates, stable-ID conflict handling, and fail-closed persistence during its review; do not treat protocol v1 as a crate 1.0 release decision.
- Conduct end-to-end comparative evaluations in real-world business scenarios.
- Keep `0.x` feature gates, `missing_docs` / doctests, Prometheus metrics, soak tests, and `cargo-deny` checks green in CI.
- Cut the next `0.x` release on demand with synchronized publishing to GitHub Releases, PyPI, and crates.io.
