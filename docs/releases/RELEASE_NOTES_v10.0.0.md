# Omega Cognitive Kernel v10.0.0 — LSP 3.17 Semantic Refactoring, Distributed Mutual-Auth Fleet & OTel/Prometheus Enterprise Control Plane

## Summary

`v10.0.0` unites **Route B** (LSP 3.17 Deep Diagnostics, Hover, Workspace Symbols & Atomic Semantic Rename) and **Route C** (Distributed Fleet Mutual Node Auth, Remote Worker Dispatch, Federated SHA-256 Audit Aggregation & Zero-Dependency OpenTelemetry/Prometheus Enterprise Control Plane) across three production PRs (`#613`, `#614`, `#615`) — while preserving **zero new third-party dependencies** (plus upgrading transitive `zbus` to `6.12.0` for `RUSTSEC-2026-0752`), `#![forbid(unsafe_code)]` across all four workspace crates, `0` non-test production `.rs` files `>= 1,000` LOC, `no_std`, WASM, Rust 1.89 MSRV (`msrv` & `bindings/python`), Rust 1.95 GUI MSRV (`std,gui`), zero plaintext secret persistence, and clean `cargo deny`.

## Highlights

### Route B — LSP 3.17 Diagnostics, Hover, Workspace Symbols & Atomic Cross-File Rename (`#613`)
1. **Semantic Inspection & Atomic Refactoring (`crates/omega-agent/src/lsp/{types,client,refactor,mod}.rs`):**
   - Adds `textDocument/hover` (`lsp_query_hover`, bounded to `MAX_LSP_HOVER_BYTES = 8 KiB`), pull/push `textDocument/diagnostic` (`lsp_query_diagnostics`), `workspace/symbol` (`lsp_query_workspace_symbols`), and `textDocument/prepareRename` + `textDocument/rename` (`lsp_rename_symbol`) supporting both `changes` and `documentChanges`.
   - **Fail-Closed Safety & Atomicity:** strict ASCII identifier validation (`validate_rename_identifier`), double repository containment (rejecting `..`, `.git/`, symlink escapes, UNC URIs, and resource file-create/delete ops), UTF-16 column-to-UTF-8 byte mapping, overlapping edit rejection, in-memory pre-flight validation of all target buffers before writing, and full atomic rollback on partial I/O failure.
   - **Transparent Static Fallback:** every new LSP operation gracefully falls back to Omega's static symbol/doc/RepoMap/merge-conflict analyzers when no language server binary is installed on the host.
2. **ReAct Semantic Refactoring Tools (`crates/omega-agent/src/runner/react/tools.rs`, `tests/v100_lsp_refactor_e2e.rs`):**
   - Adds `lsp_diagnostics`, `lsp_hover`, `lsp_workspace_symbols`, and `lsp_rename` (with write-budget, `ActionRiskTier::ReversibleWrite` autonomy gating, and multi-file rollback checkpoints), verified end-to-end against a live Python 3 stdio LSP 3.17 server.
3. **Supply-Chain Security Patch (`Cargo.lock`):**
   - Updated transitive GUI dependency `zbus` `6.11.0 -> 6.12.0` resolving `RUSTSEC-2026-0752`.

### Route C Part 1 — Distributed Fleet Mutual Node Auth, Remote Worker Dispatch & Federated Audit (`#614`)
1. **Mutual Node Authentication & mTLS Pinning (`crates/omega-agent/src/fleet/node_auth.rs`):**
   - Pure-Rust `FleetNodeIdentity`, `FleetNodeRegistry`, `FleetNodeTrustPolicy`, `FleetTransportSecurityMode` (`MutualHmac` / `MutualTlsAndHmac`), `SignedNodeEnvelope`, and bounded `NonceReplayWindow` (`MAX_REPLAY_NONCES = 4_096`) built on `omega_core::safety::crypto` (`sha256`, `hmac_sha256`, `ct_eq`).
   - Enforces cluster binding, audience (`target_node_id`) binding, key-ID rotation, constant-time mTLS leaf certificate SHA-256 fingerprint pinning, bounded clock skew (`300s`), instant node revocation, and zero raw secrets serialized on disk.
2. **Mutually Authenticated Remote Worker Dispatch Protocol (`crates/omega-agent/src/fleet/dispatch.rs`):**
   - Pure-Rust TCP HTTP/1.1 `RemoteWorkerServer` & `RemoteWorkerClient` (`/healthz`, `POST /v10/fleet/dispatch`) wrapping BOTH request and response in mutually signed envelopes with `256 KiB` body caps, W3C `traceparent` propagation, and clean RAII `Drop` shutdown.
3. **Federated SHA-256 Audit Aggregation & WAL SQLite Ingestion (`crates/omega-agent/src/fleet/federated_audit.rs`, `src/persist/fleet_sqlite.rs`):**
   - `FederatedAuditAggregator` verifies every remote node's genesis SHA-256 chain, catches rollback/truncation and split-brain equivocation fail-closed, computes deterministic cluster-wide `federated_root_sha256`, and persists atomically (`0o600`).
   - Extends `SqliteFleetAuditStore` with transactional `federated_node_audits` storage (`ingest_federated_node_audit`, `federated_audit_summary`), verified in both SQLite CI jobs (`tests/v90_sqlite_fleet_audit.rs`) and live 2-node TCP E2E (`tests/v100_distributed_fleet_e2e.rs`).

### Route C Part 2 — Enterprise OTel/Prometheus Control Plane, Dual CLI, Python `AgentRuntimeV10` & Studio `v10.0` (`#615`)
1. **Zero-Dependency OTel OTLP/JSON v1 & Prometheus 0.0.4 Control Plane (`crates/omega-agent/src/telemetry/mod.rs`):**
   - W3C `traceparent` parser/formatter/generator rejecting all-zero/malformed IDs fail-closed.
   - Bounded `OtelTraceBuffer` (`MAX_OTEL_SPANS = 2_048`) with automatic fail-closed secret-attribute scrubbing (`token`, `secret`, `password`, `api_key`, `authorization`, `cookie`, `credential` -> `[REDACTED]`) and standard OTLP/JSON v1 `ExportTraceServiceRequest` export.
   - Prometheus 0.0.4 text exposition (`render_prometheus_metrics`) with label-value newline/quote injection escaping + live loopback `ControlPlaneTelemetryServer` serving `/metrics`, `/healthz`, and `/v10/otel/traces`.
2. **Full-Stack Exposure & Adversarial Security Suite:**
   - **Dual CLI (`omega-agent` & `omega-kernel agent`):** `lsp <diagnostics|hover|workspace-symbols|rename>` and `control-plane <federated-audit-ingest|federated-audit-verify|otel-export|prometheus-metrics>`.
   - **Python SDK (`bindings/python/src/agent_v10.rs`, `.pyi`, `test_agent_runtime_v10.py`):** `AgentRuntimeV10` exposing `lsp_*`, `federated_audit_*`, `otel_export_json`, and `prometheus_metrics_snapshot`.
   - **Omega Studio (`src/bin/omega_dashboard/studio/v10_control.rs`):** collapsible `v10.0` Semantic LSP Refactor, Federated Audit Root & OTel/Prometheus Control Plane panel.
   - **Adversarial Security Regression (`crates/omega-agent/tests/v100_security_regression.rs`):** covers LSP rename confinement, distributed Fleet cross-cluster/audience/skew/weak-key attacks, OTel redaction, Prometheus injection escaping, and live HTTP telemetry endpoints.

## Quick Try Commands

```bash
# 1. LSP 3.17 semantic inspection & safe dry-run cross-file rename
omega-agent lsp hover --repo . --file crates/omega-agent/src/lsp/refactor.rs --line 1 --character 0
omega-agent lsp workspace-symbols --repo . --query lsp_rename
omega-agent lsp rename --repo . --file app.py --line 2 --character 8 --new-name modern_price --dry-run true

# 2. Federated multi-node SHA-256 audit aggregation & cluster root verification
omega-agent control-plane federated-audit-ingest --node-id worker-a --cluster-id prod-us --ledger .omega-fleet/audit_ledger.json
omega-agent control-plane federated-audit-verify

# 3. Export OTLP/JSON v1 traces & render Prometheus 0.0.4 metrics
omega-agent control-plane otel-export --service-name omega-cp --cluster-id prod-us
omega-agent control-plane prometheus-metrics --cluster-id prod-us --node-id cp-main
```

## Verification

- `python3 scripts/check-release-version.py v10.0.0`
- `python3 scripts/test-dependency-audit-gate.py`, `test-python-release-workflow.py`, `test-workflow-security.py`, `test-install-script.py`
- `cargo fmt --all -- --check` & `rustfmt --edition 2021 --check bindings/python/src/*.rs`
- Non-test production `.rs` files `>= 1,000` LOC: **0**; new third-party dependencies: **0**
- `cargo check --locked -p omega-cognitive-core --no-default-features`
- `cargo clippy --locked` (`--workspace --all-targets`, `omega-agent --features http-llm`, `--features std,gui --bin omega-dashboard --all-targets`, `--features sqlite-bundled --tests`, `bindings/python`) `-D warnings`
- Cold `RUSTDOCFLAGS="-D rustdoc::broken-intra-doc-links" cargo doc --locked --workspace --no-deps`
- `cargo package --workspace --locked --no-verify --allow-dirty` (all 4 crates `10.0.0`)
- Full Rust tests (`omega-kernel`, `omega-cognitive-agent`, `omega-cognitive-cli`, `omega-dashboard`, `v90_sqlite_fleet_audit`, `v100_lsp_refactor_e2e`, `v100_distributed_fleet_e2e`, `v100_security_regression`) & Python `pytest` (CPython `3.10–3.15` across Linux, macOS, and Windows in CI)
