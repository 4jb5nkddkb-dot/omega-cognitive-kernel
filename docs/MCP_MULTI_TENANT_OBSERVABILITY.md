# Omega MCP Guard — Multi-Tenant Isolation & Observability

Isolate state and call quotas by **team / project / environment**, export bounded-label Prometheus metrics, import the ready-to-use Grafana dashboard, and query/export audit logs.

---

## 1. Multi-Tenant State & Quota Isolation

### State Isolation in `mcp-serve`
Pass `--team`, `--project`, and `--env` alongside `--state-dir` to isolate persisted scopes and snapshots into `<state-dir>/tenants/<team>/<project>/<env>/`:

```bash
omega-kernel mcp-serve \
  --template api-gateway \
  --state-dir /var/lib/omega-mcp \
  --team payments \
  --project checkout \
  --env prod
```

### Quota & Metrics Isolation in `mcp-proxy`
Pass `--team`, `--project`, `--env`, and `--tenant-max-calls-per-minute` (or configure `[tenants."team/project/env"]` in your JSON/TOML policy file):

```bash
omega-kernel mcp-proxy \
  --upstream "npx -y @modelcontextprotocol/server-filesystem /tmp/omega-sandbox" \
  --policy-name prod-fs \
  --mode active \
  --team payments \
  --project checkout \
  --env prod \
  --tenant-max-calls-per-minute 60 \
  --audit-log /var/log/omega/mcp-audit.jsonl \
  --metrics-out /var/lib/prometheus/node-exporter/omega_mcp_payments.prom
```

---

## 2. Prometheus Metrics & Grafana Dashboard

`--metrics-out` atomically writes Prometheus exposition metrics using bounded tenant labels (`team`, `project`, `env`, `mode`, `decision`):

- `omega_mcp_proxy_calls_total` (`counter`) — broken down by `decision` (`allow`, `blocked`, `shadow_would_block`, `quota_exceeded`, `upstream_error`)
- `omega_mcp_proxy_call_duration_ms_sum` & `_count` (`counter`) — cumulative latency and call count
- `omega_mcp_proxy_tenant_quota_limit` & `omega_mcp_proxy_tenant_quota_remaining` (`gauge`) — configured per-minute quota and remaining budget

Import the prebuilt Grafana dashboard directly from:
[`examples/observability/grafana/dashboards/omega-mcp-guard.json`](../examples/observability/grafana/dashboards/omega-mcp-guard.json)

---

## 3. Query & Export Audit Logs (`mcp-audit`)

Filter JSONL audit logs by tenant, tool, decision, or time window and export to `jsonl`, `json`, or `csv`:

```bash
# Inspect all blocked or quota-exceeded calls for team=payments in prod
omega-kernel mcp-audit \
  --file /var/log/omega/mcp-audit.jsonl \
  --team payments \
  --env prod \
  --decision quota_exceeded \
  --format csv \
  --out payments-blocked.csv
```
