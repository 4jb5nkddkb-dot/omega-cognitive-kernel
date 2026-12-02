# Omega Cognitive Kernel v1.3.0

This minor release hardens long-running durability and cross-restart continuity for `AdaptiveGuard` and `AdaptiveStateMachine`, adds terminal ops subcommands for Adaptive Kernel Protocol v1, and introduces ready-to-use MCP, skill-loop, and async Python tool adapters.

## Highlights

- **CLI Adaptive Ops (`#254`):** Adds `omega-kernel adaptive-status [--json]` and `omega-kernel adaptive-recover [--params-json ...] [--json]` supporting both file and `sqlite://` state stores.
- **MCP Guardrail Server & Async Tool Decorator (`#255`):** Adds zero-dependency JSON-RPC 2.0 stdio MCP server (`examples/python/mcp_guardrail_server.py`) and thread-safe / `asyncio`-compatible `@guarded_tool` decorator (`examples/python/agent_tool_guard.py`).
- **Skill-to-Kernel Closed-Loop Runtime (`#253`):** Adds `examples/python/skill_guarded_agent.py` bridging repository `skills/*/SKILL.md` workflows with `AdaptiveGuard` across durable mid-run restarts.
- **Durability & Restart Hardening (`#251`):** Fixes `AdaptiveGuard` cross-restart sequence continuity (`next_seq` resumed from persisted state) and cleans up settled `executions_by_proposal` entries; bounds terminal `proposals`, `feedbacks`, and `expired_tombstones` in `AdaptiveStateMachine` via `completed_response_limit`; promotes PyPI classifier to `Development Status :: 5 - Production/Stable`.
- **Docs, PyPI Page & CI Stability (`#249`, `#250`, `#252`):** Adds an API selection guide in `README.md`, features `AdaptiveGuard` upfront on PyPI (`bindings/python/PYTHON_README.md`), cleans `bindings/python/src/audit.rs` Clippy warnings, and caps macOS wheel CI concurrency (`max-parallel: 2`).

## Validation

- Rust package version: `1.3.0`
- Python package version: `1.3.0`
- Rust MSRV: `1.89` (optional `gui` feature validated on Rust `1.95`)
- Python requirement: `>=3.10`
- `cargo fmt --all -- --check`
- `cargo metadata --locked --no-deps`
- `cargo clippy --locked --all-targets -- -D warnings`
- `cargo clippy --locked --features sqlite-bundled --bin omega-kernel -- -D warnings`
- `python3 scripts/check-release-version.py v1.3.0`
- `python3 scripts/test-python-release-workflow.py`

## Distribution

- Rust crate: `omega-cognitive-kernel` (`1.3.0` on crates.io)
- Python package: `omega-cognitive-kernel` (`1.3.0` on PyPI, Linux/Windows/macOS wheels for CPython 3.10–3.15 + sdist with PEP 561 stubs)
- GitHub Releases: prebuilt Linux and Windows CLI/dashboard binaries attached to `v1.3.0`
