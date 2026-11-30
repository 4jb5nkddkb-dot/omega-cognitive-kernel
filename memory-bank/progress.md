# Progress

## Milestone progress (as of 2026-11-30)

| Milestone | Status | Scope & Notes |
| --- | --- | --- |
| `v0.10.0` | Published | Released baseline across GitHub Releases, crates.io, and PyPI. |
| `v0.11.0`–`v0.15.0` (`#153`–`#201`) | Landed and `v0.15.0` released | Pluggable File/Memory/SQLite/Async storage, full `Kernel` encapsulation & `UtcTimestamp`/`BTreeMap` public surface, `missing_docs` + doctests, PEP 561 Python type stubs & context management, Prometheus metrics & 10,000-step timed soak, `thumbv7em`/`wasm32` CI gates, dependency slimming & `cli` split, and `cargo-deny` + Dependabot + `RUSTSEC-2026-0459` fix. |
| Next `0.x` release | Planned | Continue `0.x` iteration and cut the next `0.x` tag on demand with synchronized publishing to GitHub Releases, PyPI, and crates.io. |

## Design verification (2026-11-30)

At synchronized `main` `f114db4`, refined `docs/ADAPTIVE_V1.md` to Draft 0.2 and added 12 structural conformance fixtures in `docs/adaptive-v1-conformance.json`. These fixtures specify future state-machine behavior; they are not runtime protocol test results or adaptation-effect evidence. `cargo test --locked`, `cargo fmt --all -- --check`, and `cargo clippy --locked --all-targets -- -D warnings` passed on the current worktree, including the pre-existing uncommitted `src/api.rs` and `src/persist.rs` edits. JSON fixture uniqueness/shape, local Markdown links, duplicate-paragraph checks, and `git diff --check` also passed. The protocol remains unimplemented.

## Implemented in the current source tree

- **Core runtime & encapsulation:** Generic observer/decision/executor `Kernel` with `Kernel::step` in `src/api.rs`, `BanditKernel` / `Kernel::with_bandit_ucb`, and full `Kernel` encapsulation exposing `UtcTimestamp` and `BTreeMap` on the public surface.
- **Pluggable storage:** `File`, `Memory`, `SQLite`, and `Async` storage backends supporting schema-v6 JSON snapshots, atomic saves, append-only JSONL audit logs, checkpoints, and trajectory replay.
- **Python bindings:** PyO3 bindings exposing `Kernel`, `AuditLog`, and `CheckpointStore` with PEP 561 type stubs and context manager support.
- **Observability, targets & tooling:** Prometheus metrics export, 10,000-step timed soak testing, `thumbv7em` and `wasm32` CI verification gates, slimmed dependencies with a split `cli` target, `missing_docs` + doctests, and `cargo-deny` / Dependabot / `RUSTSEC-2026-0459` supply-chain hardening. See [CHANGELOG.md](../CHANGELOG.md) for the full release history.

## Next steps

1. **Review the Adaptive Kernel Protocol v1 proposal:** `docs/ADAPTIVE_V1.md` Draft 0.2 defines a proposed external observation/proposal/execution/feedback contract. It is not implemented or benchmarked. It now specifies stable caller IDs, single pending active proposals, state transitions, schema/request digests, journal recovery, bounded retention, and a conformance fixture. Preserve the uncommitted `src/api.rs`/`src/persist.rs` work and review its idempotency and invalid-telemetry semantics separately before implementation.
2. **Real-world end-to-end evaluation:** Run end-to-end comparative evaluations in real business scenarios to validate latency, stability, and decision quality under production-like workloads.
3. **Continued `0.x` refinement:** Keep `0.x` feature gates (`thumbv7em`, `wasm32`), `missing_docs`/doctests, Prometheus metrics, timed soak tests, and `cargo-deny` security checks green while iterating on the `0.x` API surface.
4. **On-demand `0.x` release cut:** When ready, cut the next `0.x` release tag and publish synchronously across GitHub Releases, PyPI, and crates.io.
