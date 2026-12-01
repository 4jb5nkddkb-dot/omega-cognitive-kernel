# Omega Cognitive Kernel v1.1.0

This minor release adds opt-in bundled SQLite compilation ergonomics, modularizes the largest core Rust files (`api` and `task`) without breaking any public exports, and hardens GitHub Release automation idempotency.

## Highlights

- **Opt-in `sqlite-bundled` Cargo feature (#241):** Adds `sqlite-bundled = ["sqlite", "rusqlite/bundled"]` so downstream consumers can enable `SqliteStateStore` without preinstalling system SQLite >= 3.54.0 headers, while preserving the `RUSTSEC-2026-0459` runtime version check.
- **Core modularization (#242, #243):** Splits `src/api.rs` into `src/api/{mod,metrics,trajectory,journal,closed_loop}.rs` and `src/task.rs` into `src/task/{mod,types,bandit,stats,benchmarks,closed_loop_bench}.rs` while keeping 100% of public `crate::api::*` and `crate::task::*` re-exports intact.
- **Release automation & docs alignment (#240):** Makes `scripts/create-github-release.py` idempotent in GitHub Actions (`gh release edit --draft=false` + `gh release upload --clobber` when a release page already exists) and aligns `v1.x` documentation across README, Python README, CHANGELOG, ROADMAP, and PRODUCT docs.

## Validation

- Rust package version: `1.1.0`
- Python package version: `1.1.0`
- Rust MSRV: `1.89` (optional `gui` feature validated on Rust `1.95`)
- Python requirement: `>=3.10`
- `cargo fmt --all -- --check`
- `cargo metadata --locked --no-deps`
- `cargo clippy --locked --all-targets -- -D warnings`
- `cargo check --no-default-features --locked`
- `cargo test --locked --features sqlite-bundled --test sqlite_state_store --test cli_sqlite_store`
- `python3 scripts/check-release-version.py v1.1.0`

## Distribution

- Rust crate: `omega-cognitive-kernel` (`1.1.0` on crates.io)
- Python package: `omega-cognitive-kernel` (`1.1.0` on PyPI, Linux/Windows/macOS wheels for CPython 3.10–3.15 + sdist)
- GitHub Releases: prebuilt Linux and Windows CLI/dashboard binaries attached to `v1.1.0`
