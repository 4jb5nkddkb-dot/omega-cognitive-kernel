# Omega Cognitive Kernel v1.2.0

This minor release ships a zero-boilerplate Python guardrail (`AdaptiveGuard`), an end-to-end live HTTP `429` rate-limit comparison example, cleaner `no_std` builds, and CI coverage for `sqlite-bundled`.

## Highlights

- **High-level Python `AdaptiveGuard` (#247):** Adds `AdaptiveGuard.keep` / `.shadow` / `.active` directly in `omega_cognitive_kernel_python` with automatic `request_id`/`proposal_id`/`execution_id`/`feedback_id` bookkeeping, native Python `dict` responses (`propose_and_apply`, `record_outcome`, `record_unknown`, `recommend_recovery`, `stats`), and full PEP 561 `.pyi` stubs.
- **End-to-end HTTP 429 guardrail example & report (#246):** Adds `examples/python/http_rate_limit_guard.py` (stdlib-only live `ThreadingHTTPServer` enforcing concurrent capacity `4 -> 2 -> 3` with real HTTP `429 Too Many Requests`) and measured `Shadow` vs `Active` report in `reports/http-rate-limit-guard-2026-12-01.md`.
- **Clean `no_std` builds & quickstart (#245):** Gates the optional `fs2` dependency behind `std` (`dep:fs2`) to eliminate the `unused dependency` warning in `--no-default-features` builds, and adds a 5-minute Python/Rust quickstart to `README.md`.
- **Bundled SQLite CI coverage (`57fe3f2`):** Adds a dedicated `SQLite bundled feature` CI job validating `sqlite-bundled` Clippy and integration tests.

## Validation

- Rust package version: `1.2.0`
- Python package version: `1.2.0`
- Rust MSRV: `1.89` (optional `gui` feature validated on Rust `1.95`)
- Python requirement: `>=3.10`
- `cargo fmt --all -- --check`
- `cargo metadata --locked --no-deps`
- `cargo clippy --locked --all-targets -- -D warnings`
- `cargo check --no-default-features --locked` (0 warnings)
- `pytest -v test_python_bindings.py` (33/33 passed)
- `python3 scripts/check-release-version.py v1.2.0`

## Distribution

- Rust crate: `omega-cognitive-kernel` (`1.2.0` on crates.io)
- Python package: `omega-cognitive-kernel` (`1.2.0` on PyPI, Linux/Windows/macOS wheels for CPython 3.10–3.15 + sdist with PEP 561 stubs)
- GitHub Releases: prebuilt Linux and Windows CLI/dashboard binaries attached to `v1.2.0`
