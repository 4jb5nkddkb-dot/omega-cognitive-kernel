# Omega Cognitive Kernel v1.5.0

This minor release moves multi-route namespace isolation (`ScopedAdaptiveGuard`) into the Rust core and PyO3 bindings, re-exports `AdaptiveGuard` and `ScopedAdaptiveGuard` at the crate root, adds multi-route `--state-dir` support to the native `omega-kernel mcp-serve` binary, and standardizes repository two-stage code review workflows.

## Highlights

- **Rust Core `ScopedAdaptiveGuard` & Crate-Root Exports (`#262`):** Adds `omega_cognitive_kernel::ScopedAdaptiveGuard` (`src/adaptive/scoped.rs`) with `BTreeMap`-ordered multi-route isolation, safe scope filename sanitization with fail-closed collision detection, and deduplicated `scope="..."` Prometheus exposition (`aggregate_prometheus_text`). Re-exports `AdaptiveGuard`, `ScopedAdaptiveGuard`, `GuardProposalResult`, and `GuardStats` at the crate root (`omega_cognitive_kernel::*`) while keeping `no_std` warning-free.
- **Native Thread-Safe PyO3 `AdaptiveGuard` & `ScopedAdaptiveGuard` (`#262`, `#264`):** Upgrades Python `AdaptiveGuard` to `Arc<Mutex<CoreAdaptiveGuard>>`, exposes native `omega_cognitive_kernel_python.ScopedAdaptiveGuard` returning live shared handles, updates PEP 561 `.pyi` stubs (with syntax compilation verified in `pytest`), and simplifies `examples/python/scoped_adaptive_guard.py` and `examples/python/agent_tool_guard.py`.
- **Multi-Route Native `omega-kernel mcp-serve --state-dir` (`#264`):** Enables a single native Rust MCP stdio server binary to govern multiple upstream routes/tools via `omega_guard_register_scope`, `omega_guard_scopes`, optional `scope` parameters on all guard tools, and aggregated `scope="..."` Prometheus metrics, while remaining 100% compatible with single-guard `--state` and `--store sqlite://...` modes.
- **Repository Code Review Playbook & CI Hardening (`#261`, `#263`):** Adds `skills/code-review/` wired into `AGENTS.md` and `.github/pull_request_template.md`, and retries transient `ghcr.io` Docker pulls with backoff in manylinux wheel CI.

## Validation

- Rust package version: `1.5.0`
- Python package version: `1.5.0`
- Rust MSRV: `1.89` (optional `gui` feature validated on Rust `1.95`)
- Python requirement: `>=3.10`
- `cargo fmt --all -- --check`
- `cargo metadata --locked --no-deps`
- `cargo metadata --manifest-path bindings/python/Cargo.toml --locked --no-deps`
- `python3 scripts/check-release-version.py v1.5.0`
- `python3 scripts/test-python-release-workflow.py`

## Distribution

- Rust crate: `omega-cognitive-kernel` (`1.5.0` on crates.io)
- Python package: `omega-cognitive-kernel` (`1.5.0` on PyPI, Linux/Windows/macOS wheels for CPython 3.10–3.15 + sdist with PEP 561 stubs)
- GitHub Releases: prebuilt Linux and Windows CLI/dashboard binaries attached to `v1.5.0`
