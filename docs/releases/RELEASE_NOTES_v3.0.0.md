# Omega Cognitive Kernel `v3.0.0` Release Notes

**Release Date:** 2026-12-10  
**Milestone:** Omega Agent Runtime (`v2.2.0 → v3.0.0`) — System-Level Linux/Ubuntu OS Packaging & Full Cross-Platform SDK Alignment

`v3.0.0` completes the multi-release **Omega Agent Runtime** evolution track, packaging the event-driven autonomous daemon, long-term model-agnostic memory, native sensors, causal observability, three-tier tool risk matrix, HITL approval workflows, and bounded reflection into a hardened Linux/Ubuntu deployment suite with live terminal telemetry and full Python SDK alignment.

## Highlights

### 1. Hardened Linux / Ubuntu `systemd` + Cgroups v2 Deployment (`#369`)
- **Production Unit Template (`deploy/systemd/omega-daemon.service`)**: Pre-configured with Cgroups v2 resource ceilings (`MemoryMax=512M`, `CPUQuota=50%`, `TasksMax=128`), strict filesystem sandboxing (`ProtectSystem=strict`, `ProtectHome=yes`, `PrivateTmp=yes`, `NoNewPrivileges=yes`, `ReadWritePaths` minimal whitelist), and automatic restart on failure.
- **One-Command OS Bootstrap (`omega-kernel init --os-profile ubuntu`)**: Scaffolds a starter `daemon.toml`, customized `omega-daemon.service`, and `install-systemd.sh` installer while creating private `0700` runtime state/memory/audit directories and auditing directory permissions (`--json` supported).

### 2. Live Terminal Telemetry (`omega-kernel top`) & Python SDK Alignment (`#370`)
- **`omega-kernel top`**: Real-time terminal dashboard aggregating daemon heartbeat/PID/task queue/circuit-breaker counts (`runtime_status.json`), HITL approval counts (`approvals.json`), long-term memory file/byte footprint with refresh delta (`memory/`), causal trace/span counts (`runtime-trace.jsonl`), and queued inbox events (`events_inbox.jsonl`). Supports `--once`, `--interval-secs`, and `--json`.
- **Python `RuntimeController` SDK (`bindings/python/`)**: Exposes `RuntimeController` in `omega_cognitive_kernel_python` (with full PEP 561 `.pyi` type stubs and `pytest` coverage) for daemon event injection (`inject_event`), aggregated runtime status (`status`), and HITL approval management (`create_approval_ticket`, `list_approvals`, `approve`, `deny`).

### 3. Complete `v2.2.0 → v3.0.0` Omega Agent Runtime Summary
- **`v2.2.0`**: Async `EventBus`, `StepBudget` hard circuit-breakers, WAL-backed `SqliteTaskQueue`, model-agnostic `ModelProvider` / `OpenAiCompatibleProvider`, outbound `McpToolAggregator`, `TaskRunner`, and `omega-kernel daemon` / `runtime status`.
- **`v2.3.0`**: Native `CronSensor`, debounced `FileWatchSensor`, authenticated `WebhookSensor`, model-agnostic `MarkdownMemoryStore` / `SqliteMemoryStore` (FTS5 + lexical fallback) / `VectorIndex`, and end-to-end `TraceLog` causal timelines in `mcp-view`.
- **`v2.4.0`**: Three-tier `ToolRiskMatrix` (`read_only` / `reversible_write` / `destructive` with strict least-privilege default), persistent TTL-bounded `ApprovalStore` + `omega-kernel approvals` CLI, and `BoundedReflector` with automatic checkpoint rollback.
- **`v3.0.0`**: Hardened `systemd` + Cgroups v2 OS packaging, `omega-kernel init --os-profile ubuntu`, `omega-kernel top`, and Python `RuntimeController` alignment.

## Compatibility & Verification
- `no_std`, `thumbv7em`, `wasm32`, Rust `1.89` MSRV, and Python 3.10–3.15 bindings remain fully green with zero breaking changes to `v2.x` `mcp-serve`, `mcp-proxy`, `mcp-view`, `AdaptiveGuard`, or `Kernel` APIs.
- See the completed [Omega Agent Runtime Roadmap](../../projects/v3.0-agent-runtime/ROADMAP.md) and [Agent Runtime Guide](../AGENT_RUNTIME.md).
