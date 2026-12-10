# Omega Cognitive Kernel `v2.3.0` Release Notes

**Release Date:** 2026-12-09  
**Track:** Omega Agent Runtime (`v2.2.0 → v3.0.0`) — Phase 2: Perception, Long-Term Memory & Full-Chain Observability

`v2.3.0` equips the autonomous agent runtime with real environmental sensors, model-agnostic cross-session long-term memory, and end-to-end causal tracing surfaced directly in the read-only `omega-kernel mcp-view` control plane.

## Highlights

### 1. Native Environmental Sensors (`#361`)
- **`CronSensor` & `CronSchedule`**: Standard 5-field cron expression parsing (`*`, ranges, lists, step values) with per-minute deduplication and overlap prevention.
- **`FileWatchSensor`**: Cross-platform directory watcher enforcing canonical path whitelists, traversal rejection, and configurable debounce intervals (`DEFAULT_FS_DEBOUNCE_MS`).
- **`WebhookSensor`**: Local HTTP webhook endpoint with bearer/API-key authentication and bounded request body limits (`DEFAULT_MAX_WEBHOOK_BODY_BYTES`).

### 2. Model-Agnostic Cross-Session Long-Term Memory (`#362`)
- **`MemoryProvider` Unified Interface**: Decouples persistent knowledge from any specific LLM so switching models preserves 100% of memory and recall quality.
- **`MarkdownMemoryStore` + `Vault`**: Plaintext or `XChaCha20-Poly1305` encrypted (`--encrypt-state`) Markdown knowledge archives with namespace isolation and lexical recall.
- **`SqliteMemoryStore` (FTS5 + Graceful Fallback)**: WAL-backed SQLite store with FTS5 `bm25()` full-text search when compiled in, transparently falling back to tokenized lexical scoring on system SQLite builds without `-DSQLITE_ENABLE_FTS5`, plus optional Markdown archive mirroring.
- **`VectorIndex` / `InMemoryVectorIndex` & `consolidate()`**: Zero-dependency cosine-similarity vector recall slot and importance decay/pruning consolidation.

### 3. Full-Chain Causal `TraceLog` & `mcp-view` Timeline Upgrade (`#363`)
- **`AuditEvent::TraceSpan`**: Additive `#[non_exhaustive]` audit variant capturing `trace_id`, `task_id`, `stage`, `label`, `detail`, `duration_ms`, and `ok` with privacy redaction support and `AuditSummary.trace_spans`.
- **`TraceLog` & `TaskRunner` Integration**: Backward-compatible `.with_trace_log(...)` and `.with_memory_provider(...)` builders automatically emit the full five-stage causal chain (`Trigger -> Memory -> Plan -> Tool -> Outcome`) and consolidate completed task memory.
- **Upgraded `omega-kernel mcp-view`**: Added `--trace-log <PATH>` (and auto-discovery of `<state-dir>/runtime-trace.jsonl`), `runtime_traces` in `GET /api/v1/summary`, read-only `GET /api/v1/traces` and `GET /api/v1/traces/<trace_id>` endpoints, and an HTML causal timeline table.

## Compatibility & Verification
- `no_std`, `thumbv7em`, `wasm32`, Rust `1.89` MSRV, and Python 3.10–3.15 bindings remain fully green with zero breaking changes to `v2.1.0` / `v2.2.0` APIs or CLI flags.
- See the [Omega Agent Runtime Roadmap](../../projects/v3.0-agent-runtime/ROADMAP.md) for the upcoming `v2.4.0` (3-tier tool risk matrix, HITL approvals, bounded reflection) and `v3.0.0` (`systemd` + Cgroups v2 OS profile) milestones.
