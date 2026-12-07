# HA Lease Operational Metrics

`LeaseManager::operational_metrics()` and `LeaseManager::to_prometheus_text()` (also aggregated automatically by `ScopedAdaptiveGuard::to_prometheus_text()` when HA is enabled) expose low-cardinality operational metrics for leader election, fencing, failover reconciliation, and remote cleanup.

## Cardinality Policy

All `omega_ha_lease_*` Prometheus series attach **only** the bounded label `backend` (`in_memory`, `etcd`, `consul`, or `custom`). High-cardinality identifiers (`holder_id`, `lease_key`, session IDs, or lease IDs) are **never** emitted as Prometheus labels.

## Metric Reference

| Metric Name | Type | Labels | Description |
| :--- | :--- | :--- | :--- |
| `omega_ha_lease_renew_duration_ms_sum` | `counter` | `backend` | Cumulative lease renewal latency in milliseconds |
| `omega_ha_lease_renew_duration_ms_count` | `counter` | `backend` | Total lease renewal observations |
| `omega_ha_lease_renew_duration_ms_max` | `gauge` | `backend` | Maximum single lease renewal latency observed (ms) |
| `omega_ha_lease_loss_total` | `counter` | `backend` | Total detected leader lease losses (expiry or supersession) |
| `omega_ha_lease_epoch_changes_total` | `counter` | `backend` | Total leader fencing epoch transitions |
| `omega_ha_lease_current_epoch` | `gauge` | `backend` | Latest leader fencing epoch held by this instance |
| `omega_ha_lease_fenced_rejections_total` | `counter` | `backend` | Total HA writes/proposals rejected due to non-leader or stale epoch |
| `omega_ha_lease_reconcile_duration_ms_sum` | `counter` | `backend` | Cumulative failover reconciliation duration in milliseconds |
| `omega_ha_lease_reconcile_duration_ms_count` | `counter` | `backend` | Total failover reconciliations completed |
| `omega_ha_lease_reconcile_duration_ms_max` | `gauge` | `backend` | Maximum single failover reconciliation duration (ms) |
| `omega_ha_lease_cleanup_pending` | `gauge` | `backend` | Unique leases currently queued for remote cleanup retry |
| `omega_ha_lease_cleanup_failed_total` | `counter` | `backend` | Total failed remote lease cleanup attempts |
| `omega_ha_lease_cleanup_succeeded_total` | `counter` | `backend` | Total succeeded remote lease cleanup attempts |

## Alert Rules

Production `PrometheusRule` alerts for these metrics are defined in [`deploy/alerts/omega-guardrails.yaml`](../deploy/alerts/omega-guardrails.yaml) under the `omega-ha-lease.rules` group (`OmegaLeaseLossDetected`, `OmegaLeaseFencedRejections`, `OmegaLeaseCleanupPending`, `OmegaLeaseRenewLatencyHigh`), linked to [`docs/operations/RECOVERY_RUNBOOK_v1.8.2.md`](operations/RECOVERY_RUNBOOK_v1.8.2.md).
