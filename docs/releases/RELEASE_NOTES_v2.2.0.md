# Omega Cognitive Kernel / Omega Agent Runtime v2.2.0 Release Notes

**`v2.2.0`** launches the **Omega Agent Runtime** track (`v2.2.0 → v3.0.0`), extending `omega-cognitive-kernel` from a passive AI safety gatekeeper into a persistent, event-driven autonomous agent runtime while preserving `no_std`, `wasm32`, and Rust `1.89` MSRV core boundaries.

## What Shipped in v2.2.0

1. **Autonomous Runtime Contracts, Async Event Bus & Crash-Recoverable SQLite Task Queue (`#357`):**
   - Added the optional `runtime` Cargo feature (`runtime = ["std", "dep:tokio"]`) and `src/runtime/` contracts (`RuntimeConfig`, `TriggerEvent` with causal `trace_id`, `TriggerSource`, `TaskRecord`, `TaskStatus`, and hard `StepBudget` circuit breakers for `max_steps`, `max_tokens`, and `wall_clock_timeout_ms`).
   - Added `EventBus` and prefix-filtered `EventSubscription` with non-panicking lag tracking.
   - Added `TaskQueue`, `InMemoryTaskQueue`, and WAL-backed `SqliteTaskQueue` (`PRAGMA synchronous = FULL`, `IMMEDIATE` atomic claiming, and `recover_interrupted()` crash recovery).
2. **Model-Agnostic Reasoning Layer, Outbound MCP Aggregator & Bounded Task Runner (`#358`):**
   - Added `ModelProvider` and `OpenAiCompatibleProvider` so local (Ollama/vLLM) or hosted OpenAI-compatible models can be swapped without coupling memory or tools.
   - Added `McpToolAggregator` (`StdioMcpTransport`, `HttpMcpTransport`) enforcing per-server tool allow/deny policies, bounded adaptive rate-limit valves, and fail-closed `fsync` write-ahead JSONL audit logging before every downstream tool invocation.
   - Added `TaskRunner<Q, P>` connecting `TaskQueue`, `ModelProvider`, and `McpToolAggregator` under hard `StepBudget` circuit breaking.
3. **`omega-kernel daemon` & `runtime status` CLI + Quickstart Docs (`#359`):**
   - Added `omega-kernel daemon` (`--daemon-config`, `--state-dir`, `--heartbeat-secs`, `--max-steps`, `--max-tokens`, `--timeout-ms`, `--encrypt-state`, `--foreground`, `--once`, `--max-ticks`) and `omega-kernel runtime status [--json]`.
   - Added [Omega Agent Runtime Guide](../AGENT_RUNTIME.md) and the multi-release [v2.2.0 → v3.0.0 Roadmap](../../projects/v3.0-agent-runtime/ROADMAP.md) (`#356`).

## Verification

- Verified `cargo fmt`, `no_std`, `wasm32`, `MSRV Rust 1.89`, `Clippy -D warnings`, `sqlite-bundled`, and Python bindings across GitHub Actions CI.
- Verified locked Cargo metadata (`Cargo.lock` and `bindings/python/Cargo.lock`), `scripts/check-release-version.py v2.2.0`, and `scripts/test-python-release-workflow.py`.
