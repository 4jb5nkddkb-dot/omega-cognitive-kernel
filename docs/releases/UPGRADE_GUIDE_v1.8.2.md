# Omega Cognitive Kernel v1.8.2 Upgrade Guide

## Upgrading from v1.8.1 to v1.8.2

### Rust Crate

Update `Cargo.toml`:

```toml
[dependencies]
omega-cognitive-kernel = "1.8.2"
```

### Python Bindings

```bash
pip install --upgrade omega-cognitive-kernel==1.8.2
```

## Key Behavior Changes & Compatibility

1. **Explicit Fenced Persistence Capability for HA (`PH-001`):**
   - Custom `StateStore` implementations attached to HA sessions must explicitly advertise `supports_fenced_persistence() -> true`. Built-in File, Memory, SQLite, and Async adapters already implement this.
   - Prefer `ScopedAdaptiveGuard::try_with_lease(...)` for fallible HA setup; the legacy `with_lease(...)` signature remains compatible and fails closed on non-fenced stores.
2. **Hardened etcd / Consul Transport (`PH-010`, `PH-013`, `PH-020`):**
   - Auth credentials (`with_consul_acl_token`, `with_etcd_authorization`) require `https://` endpoints and fail closed on 401/403 or untrusted TLS certificates without retrying.
   - Remote cleanup failures surface `LeaseError::CleanupFailed` and queue idempotent retries via `LeaseManager::drain_pending_cleanups()`.
   - Dynamic TTL hot reloads propagate atomically to backends via `LeaseManager::update_ttl()` / `reload_ttl_from_toml()`.
3. **Observability & Alerting (`PH-030`, `PH-031`):**
   - `ScopedAdaptiveGuard::to_prometheus_text()` now appends low-cardinality `omega_ha_lease_*` metrics when a `LeaseManager` is attached (see [docs/LEASE_METRICS.md](../LEASE_METRICS.md)).
   - Deploy the updated `omega-ha-lease.rules` group from `deploy/alerts/omega-guardrails.yaml`.
   - With `--features otel`, `OtelExporter::force_flush()` and `OtelExporter::last_export_error()` now surface underlying gRPC export errors (including `UNAUTHENTICATED` and timeout), and `OtelConfig` redacts header values in `Debug`.

## Pre-Upgrade Checklist & Rollback

1. Record the current binary/wheel version, storage backend (File or SQLite), and active HA leader status.
2. Back up the complete state directory (including `.fenced` and `.lock` files for File stores, or use SQLite backup API for SQLite WAL stores) before upgrading.
3. Verify post-upgrade health with `omega-kernel status`, `omega-kernel adaptive-status`, and `omega_ha_lease_*` Prometheus metrics.
4. For incident recovery or rollback procedures, follow [docs/operations/RECOVERY_RUNBOOK_v1.8.2.md](../operations/RECOVERY_RUNBOOK_v1.8.2.md); never delete `.fenced` envelopes or reset fencing epochs manually.
