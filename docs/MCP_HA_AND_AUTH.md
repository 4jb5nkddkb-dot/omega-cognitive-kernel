# Omega MCP Guard — Identity, Durable Audit & High Availability

Production deployment guide for caller authentication (**API Key** & **OIDC**), **write-ahead durable audit** (`fsync` before returning responses), and **multi-instance HA failover**.

---

## 1. Caller Authentication (`API Key` & `OIDC`)

Enable authentication on `omega-kernel mcp-proxy` with `--auth-config`, `--api-key`, or `--require-auth`:

```json
{
  "require_auth": true,
  "api_keys": [
    {
      "subject": "svc-payments",
      "key_sha256": "<64-char-hex-sha256>",
      "team": "payments",
      "project": "checkout",
      "env": "prod"
    }
  ],
  "oidc": {
    "issuer": "https://idp.example.com",
    "audience": "omega-mcp-guard",
    "hs256_secret": "<shared-secret-or-use-userinfo_url>"
  }
}
```

Callers pass credentials in `params._meta.api_key`, `params._meta.authorization: "Bearer <jwt>"`, or `OMEGA_MCP_CALLER_TOKEN`. Unauthenticated or invalid requests fail closed (`-32001`) before touching upstream tools and record `decision: "auth_denied"`.

---

## 2. Write-Ahead Durable Audit

When `--audit-log <PATH>` is configured on `mcp-proxy`, every `tools/call` audit record (`ts_ms`, `team`, `project`, `env`, `caller_subject`, `auth_method`, `tool`, `decision`) is flushed and `sync_data()` (`fsync`) **before** the tool response is returned to the caller. If audit persistence fails, the proxy fails closed and never returns an un-audited tool response.

---

## 3. Multi-Instance HA & Failover Bounds

Run multiple `omega-kernel mcp-serve` instances against a shared `--state-dir` backed by `etcd` or `consul` leases:

```bash
omega-kernel mcp-serve \
  --state-dir /mnt/shared-omega-state \
  --template api-gateway \
  --mode active \
  --lease-backend etcd \
  --lease-endpoint http://127.0.0.1:2379 \
  --lease-key omega/mcp-guard/leader \
  --lease-holder instance-a \
  --lease-ttl-secs 15
```

- **Default Lease TTL:** `15s` (`DEFAULT_LEASE_TTL` in `src/ha/lease.rs`)
- **Failover Upper Bound `N`:** `N = min(max(TTL × 2, TTL + 10s), 30s) = 30s`
- Verified by `tests/mcp_ha_auth_failover.rs`: killing the primary instance (`SIGKILL`) allows the standby instance to take over shared state within `< N` with strictly advancing fencing epochs and zero lost audit records.
