# Omega Cognitive Kernel v0.17.1

This release packages the current `0.17.x` runtime and Python bindings with the Adaptive Kernel Protocol v1 evaluation entry point and synchronized release documentation.

## Highlights

- Add `omega-kernel adaptive-eval [--json]` for the preregistered Adaptive Kernel Protocol v1 Phase 3 controlled evaluation.
- Modularize the CLI implementation under `src/cli/{mod,args,helpers}.rs` and extract task tests for clearer maintenance.
- Synchronize the README, Python package documentation, architecture notes, product documentation, MSRV notes, and Memory Bank references with the `0.17.x` and schema v7 baseline.

## Validation

- Rust package version: `0.17.1`
- Python package version: `0.17.1`
- Rust MSRV: `1.89`
- Python requirement: `>=3.10`
- `cargo fmt --all -- --check`
- `cargo check --locked`
- `cargo clippy --locked --all-targets -- -D warnings`
- `cargo test --locked --lib` — 242 tests passed
- `cargo package --locked`
- `cargo publish --locked --dry-run`
- Python sdist reproducibility check and package metadata validation

## Distribution

- Rust crate: `omega-cognitive-kernel`
- Python package: `omega-cognitive-kernel`
- Python wheels are built by the release workflow for Linux manylinux2014, Windows, and macOS universal2 across CPython 3.10–3.15.

This release does not represent the planned `v1.0.0` release. The `v1.0.0` architecture notes remain a separate future release plan.
