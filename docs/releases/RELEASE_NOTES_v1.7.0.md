# Omega Cognitive Kernel v1.7.0

This minor release delivers reproducible L0 closed-loop fault-injection benchmarks, exposes Rust-core `AttributionTracker` to Python and native MCP clients, adds per-scope SQLite WAL persistence for `ScopedAdaptiveGuard` and `omega-kernel mcp-serve`, and ships a 3-minute MCP & async gateway quickstart kit.

## Highlights

- **L0 Closed-Loop Fault-Injection Benchmark & Report (`#270`):** Adds deterministic 5-seed comparison (`examples/l0_closed_loop_eval.rs`) and archived results (`reports/l0-closed-loop-eval-2026-12-03.md`) demonstrating blind-confidence exposure, **0** false sensor adaptations, **0** drift memory pollutions, and a **37.4%** drift mean error reduction (`0.6404 -> 0.4011`).
- **Python & MCP `AttributionTracker` (`#271`):** Adds `no_std` `AttributionTracker::observe_metrics`, exposes thread-safe `omega_cognitive_kernel_python.AttributionTracker` with PEP 561 `.pyi` stubs, and adds the `omega_guard_classify` tool (8 tools total) to `omega-kernel mcp-serve`.
- **SQLite WAL Multi-Route Persistence (`#272`):** Adds `ScopedAdaptiveGuard::with_sqlite_dir` (`#[cfg(feature = "sqlite")]`) storing isolated `<scope>.db` WAL databases with fail-closed filename collision detection, wired into `omega-kernel mcp-serve --state-dir --state-dir-backend sqlite`.
- **3-Minute MCP Quickstart & Async Gateway Middleware (`#273`):** Adds `docs/MCP_QUICKSTART.md` (Claude Desktop / Cursor copy-paste configs + Prometheus scraping) and zero-dependency `examples/python/async_gateway_middleware.py`.

## Validation

- Rust package version: `1.7.0`
- Python package version: `1.7.0`
- Rust MSRV: `1.89` (optional `gui` feature validated on Rust `1.95`)
- Python requirement: `>=3.10`
- `cargo fmt --all -- --check`
- `cargo metadata --locked --format-version 1`
- `cargo metadata --manifest-path bindings/python/Cargo.toml --locked --format-version 1`
- `python3 scripts/check-release-version.py v1.7.0`
- `python3 scripts/test-python-release-workflow.py`

## Distribution

- Rust crate: `omega-cognitive-kernel` (`1.7.0` on crates.io)
- Python package: `omega-cognitive-kernel` (`1.7.0` on PyPI, Linux/Windows/macOS wheels for CPython 3.10–3.15 + sdist with PEP 561 stubs)
- GitHub Releases: prebuilt Linux and Windows CLI/dashboard binaries attached to `v1.7.0`
