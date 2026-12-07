# Omega Cognitive Kernel v1.8.2 Release Notes

`v1.8.2` completes the **Production Hardening** track (`PH-000` through `PH-050`), hardening HA leader-lease transport, fenced persistence crash recovery, low-cardinality operational metrics, OpenTelemetry OTLP/gRPC collector verification, and supply-chain CI gates.

## Highlights

### HA Lease Transport, Integration & Semantics
- **Hardened Transport (`PH-010`, `#294`):** Added `LeaseTransportConfig` for `EtcdLeaseBackend` and `ConsulLeaseBackend` with bounded connect/global timeouts, safe idempotent retries, HTTPS-only auth headers, optional custom CA / mTLS, strict endpoint validation, disabled redirects/proxies, and redacted `Debug` output.
- **Stateful Consul & etcd v3 Integration Suites (`PH-011`, `#295`; `PH-012`, `#296`):** Added always-on stateful HTTP/TLS integration tests (`tests/consul_lease_integration.rs`, `tests/etcd_lease_integration.rs`), `deploy/ha-integration/docker-compose.yml`, and `docs/operations/HA_INTEGRATION_TESTING.md` covering dual-holder contention, renew/keepalive, release/revoke, TTL expiry, monotonic `ModifyIndex`/`mod_revision` epochs, 5xx retries, disconnects, service restarts, TLS, and ACL/auth enforcement.
- **Cleanup & Dynamic TTL Consistency (`PH-013`, `#297`; `PH-020`, `#298`):** Added `LeaseError::CleanupFailed`, `LeaseCleanupMetrics`, idempotent `LeaseManager::drain_pending_cleanups()`, `LeaseBackend::set_ttl()`, `LeaseManager::update_ttl()`, and `ttl_generation` race guards.

### Fenced Persistence & Async Parity
- **HA Capability Guard (`PH-001`, `#293`):** Required explicit `supports_fenced_persistence()` on stores attached to HA sessions (`ScopedAdaptiveGuard::try_with_lease`) and revalidated active lease + fencing epoch before every HA commit.
- **Fenced Crash Matrix (`PH-021`, `#299`):** Verified File/SQLite fenced commit fault matrices (partial write, `StorageFull`, flush, sync, rename, parent-sync, `SIGKILL`, corrupted `.fenced` / SQLite payload fail-closed, `SQLITE_FULL`, writer-lock `BUSY`, and independent SQLite `COMMIT` failure rollback).
- **Async Parity (`PH-022`, `#300`):** Verified `AsyncStateStore` fenced revision/epoch parity across async adapters and Tokio blocking pools.

### Observability, Alerts & Supply-Chain Security
- **Low-Cardinality HA Lease Metrics & Alerts (`PH-031`, `#302`):** Added `LeaseOperationalMetrics`, `LeaseManager::to_prometheus_text()`, `docs/LEASE_METRICS.md`, and the `omega-ha-lease.rules` `PrometheusRule` alert group in `deploy/alerts/omega-guardrails.yaml` with bounded `backend` labels only.
- **Real OTLP/gRPC Collector E2E & Error Visibility (`PH-030`, `#301`):** Added in-process `tonic` HTTP/2 OTLP collector E2E tests (`tests/otel_collector_e2e.rs`), surfaced underlying gRPC export errors (including `UNAUTHENTICATED` and timeout) in `OtelError::Flush` and `OtelExporter::last_export_error()`, and redacted `OtelConfig` header values in `Debug`.
- **Operations & CI Hardening (`PH-032`, `PH-040`, `PH-041`, `PH-042`):** Added [v1.8.2 Recovery Runbook](../operations/RECOVERY_RUNBOOK_v1.8.2.md), blocking `cargo-deny`/`cargo-audit` PR gates, least-privilege workflow checks, and release provenance verification.

## Upgrade & Operations

- See [Upgrade Guide (v1.8.2)](UPGRADE_GUIDE_v1.8.2.md) for Rust/Python upgrade commands and HA compatibility notes.
- See [Recovery Runbook (v1.8.2)](../operations/RECOVERY_RUNBOOK_v1.8.2.md) and [Lease Metrics](../LEASE_METRICS.md) for production alerting and incident procedures.
