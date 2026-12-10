# Omega Cognitive Kernel `v3.1.0` Release Notes

**Release Date:** 2026-12-10  
**Focus:** Full Autonomous Daemon Closed Loop, Governance Red Lines & Ubuntu E2E Verification

`v3.1.0` connects all autonomous runtime building blocks shipped in `v2.2.0–v3.0.0` into a single end-to-end closed loop inside `omega-kernel daemon`, codifies explicit security boundaries and maintainer red lines, and adds a self-contained Ubuntu end-to-end smoke test script.

## Highlights

### 1. Full Autonomous Daemon Closed Loop (`#372`)
- **Offset-Tracked Durable Event Inbox (`events_inbox.jsonl` + `events_inbox.offset`)**: Automatically drains newly appended `TriggerEvent` entries (directly interoperable with Python `RuntimeController.inject_event`), handles file truncation/rotation safely, avoids partial-line reads, and persists byte offsets so restarts never re-execute consumed events.
- **Native Sensor Polling (`DaemonConfigFile`)**: Supports declarative `cron_sensors`, debounced path-whitelisted `file_watch_sensors`, and non-blocking localhost authenticated HTTP `webhook` ingress in TOML/JSON daemon configs (all `#[serde(default)]` for backwards compatibility).
- **Automatic Memory, Trace, Reflection & HITL Wiring**: `TaskRunner` automatically mounts persistent `ApprovalStore`, `TraceLog` (`runtime-trace.jsonl`), `MemoryProvider` (`SqliteMemoryStore` with Markdown mirror when `sqlite` is enabled, or `MarkdownMemoryStore`), and bounded `ReflectionPolicy`.
- **Automatic HITL Approval Reconciliation**: Each daemon tick sweeps expired TTL approval tickets, automatically resumes `WaitingApproval` tasks after operator `approve`, and safely transitions `deny`/expired tasks to `TaskStatus::Failed`.
- **Closed-Loop Telemetry**: Extends `RuntimeStatusSnapshot` with `inbox_events_consumed`, `sensor_events_emitted`, `approvals_resumed`, and `approvals_rejected`, displayed in `omega-kernel runtime status` and `omega-kernel top`.

### 2. Explicit Security Boundaries & Governance Red Lines (`#373`)
- Added root [`SECURITY_BOUNDARIES.md`](../../SECURITY_BOUNDARIES.md) (cross-linked from [`SECURITY.md`](../../SECURITY.md)) codifying the project's defensive scope, safe operating zone, five non-negotiable red lines, explicit non-goals and warranty disclaimer, and five maintainer early-warning signals.

### 3. Self-Contained Ubuntu E2E Smoke Test (`#374`)
- Added [`examples/runtime/ubuntu_smoke_test.sh`](../../examples/runtime/ubuntu_smoke_test.sh) exercising `init --os-profile ubuntu` → `daemon` (inbox + cron + file-watch + authenticated webhook + memory + trace) → `top` (`--once` / `--json` assertions) → `mcp-view --trace-log --once-json` in an isolated temporary workspace.

## Compatibility & Verification
- `no_std`, `thumbv7em`, `wasm32`, Rust `1.89` MSRV, and Python 3.10–3.15 bindings remain fully green with zero breaking changes.
