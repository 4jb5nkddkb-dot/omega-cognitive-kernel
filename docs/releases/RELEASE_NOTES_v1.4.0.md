# Omega Cognitive Kernel v1.4.0

This minor release adds kernel-enforced safety bounds (`ParameterBound`), native Prometheus metrics export for Adaptive Kernel Protocol v1, a single-binary native Rust MCP stdio server (`omega-kernel mcp-serve`), and multi-route namespace isolation (`ScopedAdaptiveGuard`).

## Highlights

- **Kernel-enforced `ParameterBound` (`#257`):** Adds `ParameterBound { min, max, max_step_delta }` and `AdaptiveError::ParameterOutOfBounds`, persisted in schema v7 and validated fail-closed on every proposal across `AdaptiveStateMachine`, `DurableAdaptiveSession`, and Python `AdaptiveSession`/`AdaptiveGuard` (`set_parameter_bounds` / `set_bounds`).
- **Adaptive Prometheus metrics export (`#257`):** Adds `no_std` + `alloc` compatible `to_prometheus_text()` across Rust and Python adaptive surfaces (`omega_adaptive_confirmed_version`, `omega_adaptive_revision`, `omega_adaptive_active_permission_granted`, `omega_adaptive_reconciliation_required`, `omega_adaptive_learning_updates_total`, `omega_adaptive_retained_records`, and `omega_adaptive_param{name="..."}`).
- **Native Rust CLI `omega-kernel mcp-serve` (`#258`):** Single-binary JSON-RPC 2.0 stdio MCP server supporting `--state <file>` and `--store sqlite://<path>`, `--mode keep|shadow|active`, `--baseline-json`, and `--bounds-json`, exposing 5 MCP tools (`omega_guard_status`, `omega_guard_propose`, `omega_guard_record_outcome`, `omega_guard_recommend_recovery`, `omega_guard_metrics`).
- **Multi-route `ScopedAdaptiveGuard` (`#258`):** Adds `examples/python/scoped_adaptive_guard.py` isolating independent `AdaptiveGuard` instances per upstream route/tool scope with per-scope bounds and aggregated `scope="..."` Prometheus exposition.

## Validation

- Rust package version: `1.4.0`
- Python package version: `1.4.0`
- Rust MSRV: `1.89` (optional `gui` feature validated on Rust `1.95`)
- Python requirement: `>=3.10`
- `cargo fmt --all -- --check`
- `cargo metadata --locked --no-deps`
- `cargo clippy --locked --all-targets -- -D warnings`
- `cargo clippy --locked --features sqlite-bundled --bin omega-kernel -- -D warnings`
- `python3 scripts/check-release-version.py v1.4.0`
- `python3 scripts/test-python-release-workflow.py`

## Distribution

- Rust crate: `omega-cognitive-kernel` (`1.4.0` on crates.io)
- Python package: `omega-cognitive-kernel` (`1.4.0` on PyPI, Linux/Windows/macOS wheels for CPython 3.10–3.15 + sdist with PEP 561 stubs)
- GitHub Releases: prebuilt Linux and Windows CLI/dashboard binaries attached to `v1.4.0`
