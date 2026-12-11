# Omega Cognitive Kernel `v3.2.0` Release Notes

**Release Date:** 2026-12-10  
**Focus:** 7x24 Runtime Hardening (Rounds 2-5), Deterministic `SelfModel` & `PositiveCharter`

`v3.2.0` hardens the autonomous daemon for unattended 7x24 operation across concurrency, bounded memory/disk growth, crash-safe HITL resume checkpoints, and cooperative shutdown—and introduces deterministic metacognitive self-awareness (`SelfModel`) and constitutional alignment gating (`PositiveCharter`) before any live LLM is connected.

## Highlights

### 1. Deterministic Metacognition & Positive Alignment (`#381`)
- **`SelfModel` & `SelfModelStore` (`src/runtime/metacognition.rs`)**: Aggregates causal `TraceLog` spans, HITL `ApprovalStore` tickets, and queue counters into an atomic `<state_dir>/self_model.json` snapshot (`SelfAwarenessSnapshot`), tracking per-tool reliability, composite health score, explicit constitutional boundaries, and dynamically detected limitations—injected into `TaskRunner` context before planning and surfaced in `omega-kernel top`.
- **`PositiveCharter` Constitutional Gate (`src/runtime/metacognition.rs`, `src/runtime/runner.rs`)**: Enforces five deterministic alignment principles (`AntiSelfModification`, `LeastPrivilege`, `HumanSovereignty`, `TruthfulReporting`, `ConstructiveBeneficence`) before tool execution and before accepting final task output (blocking attempts to mutate protected kernel state or claim success after tool failures).

### 2. 7x24 Runtime Hardening (`#377`, `#378`, `#379`, `#380`)
- **Bounded I/O & Log Rotation**: Enforced 4 MiB HTTP response caps (`OpenAiCompatibleProvider`, `HttpMcpTransport`), 2 MiB stdio MCP response caps with `ChildGuard` zombie reaping, 4 MiB trailing-tail reads in `TraceLog::list_timelines`, 1 MiB safe `events_inbox.jsonl` rotation, 16 MiB `runtime-trace.jsonl` rotation, and 8 MiB `approvals-audit.jsonl` rotation.
- **Fail-Closed HITL & Durable Resume Checkpoints**: Persisted `WaitingApprovalCheckpoint` (`messages` + `pending_calls`) in `TaskQueue` and `SqliteTaskQueue` (`resume_checkpoint_json`) so resumed tasks execute approved calls directly without re-running prior steps; hardened `WebhookSensor` header/line/timeout limits.
- **Multi-Process Locks & Cooperative Lifecycle**: Added OS-level `fs2` advisory locks on `approvals.lock`, `events_inbox.lock`, and non-blocking `daemon.lock`; added periodic memory consolidation (every 100 ticks) and responsive `<state_dir>/daemon.stop` cooperative shutdown.

## Compatibility & Verification
- `no_std`, `thumbv7em`, `wasm32`, Rust `1.89` MSRV, and Python 3.10-3.15 bindings remain fully green with zero breaking changes.
