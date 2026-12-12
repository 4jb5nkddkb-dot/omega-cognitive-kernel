# Active Context

## Source snapshot

Updated as of `2026-12-11` following the `v3.2.0` release line and post-`v3.2.0` runtime hardening (`PH-052`–`PH-054`).

- **Published release baseline:** `v3.2.0` (GitHub Releases, crates.io, and PyPI with 18 wheels + 1 sdist).
- **On-disk schema:** `CURRENT_SCHEMA_VERSION = 7` (migrates `v0`–`v6` safely; legacy snapshots never gain active adaptation permission implicitly).
- **Core compatibility:** Rust `1.89` core MSRV (`1.95` optional GUI), CPython `3.10`–`3.15`, `#![forbid(unsafe_code)]`, `no_std` + `alloc` core.

## Current implementation focus (`v3.0.0`–`v3.2.0` + `PH-052`–`PH-054` landed on `main`)

The `main` tree (see [CHANGELOG.md](../CHANGELOG.md)) now incorporates:

- **Omega Agent Runtime (`v3.0.0`–`v3.2.0`):** Autonomous daemon closed loop (`events_inbox.jsonl`, `cron_sensors`, `file_watch_sensors`, authenticated `WebhookSensor`), `TaskRunner` with `MemoryProvider` / `TraceLog` / `ApprovalStore` / `ReflectionPolicy`, `SelfModel` & `PositiveCharter` (`src/runtime/metacognition.rs`), Ubuntu `systemd` + Cgroups v2 deployment (`omega-kernel init --os-profile ubuntu`), `omega-kernel top`, and Python `RuntimeController`.
- **7×24 Runtime & LLM/MCP Hardening (`PH-052`–`PH-054`):** Behavioral tests for `install-ubuntu.sh` and `set -euo pipefail` fix (`#394`), OpenAI multi-turn `tool_calls` serialization & `OMEGA_MODEL_API_KEY` / `OPENAI_API_KEY` fallback (`#396`), and policy-filtered MCP `tools/list` auto-discovery for `HttpMcpTransport` / `StdioMcpTransport` (`#398`).
- **Core & Protocol Foundations:** `no_std` `AdaptiveStateMachine` (Stable v1), pluggable `File`/`Memory`/`SQLite`/`Async` stores, `BTreeMap`/`UtcTimestamp` public API, Prometheus metrics, `thumbv7em`/`wasm32` CI gates, and `cargo-deny`.

## Open engineering priorities

- Modularize remaining 1,000+ line production files (`src/cli/runtime.rs`, `src/runtime/runner.rs`, `src/cli/mcp_proxy.rs`, `src/main.rs`, `src/runtime/mcp_client.rs`, `src/runtime/memory_store.rs`) while preserving `#[forbid(unsafe_code)]` and all CI feature gates.
- Continue real-world 7×24 unattended runtime verification and integration hardening.
