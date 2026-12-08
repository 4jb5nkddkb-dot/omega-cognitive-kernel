# Omega Cognitive Kernel / Omega MCP Guard v2.0.0 Release Notes

**`v2.0.0`** completes the **Omega MCP Guard (`v1.9.0 → v2.0.0`)** product roadmap on top of the `v1.8.3` (`MIT OR Apache-2.0`) production-hardened core.

## What Shipped in v2.0.0

1. **5-Minute Onboarding & Built-In Templates (`mcp-serve`, `docs/MCP.md`):**
   - Added `--template <api-gateway|agent-tools|strict-safe>` and `--list-templates` to `omega-kernel mcp-serve` with `shadow` mode as the safe default.
   - Added copy-paste Claude Desktop / Cursor configs (`examples/mcp/`), a 30-second before/after demo (`examples/mcp/demo_30s.py`), and an animated terminal GIF (`docs/assets/mcp-guard-30s-demo.gif`).
2. **Transparent MCP Guardrail Proxy (`mcp-proxy`, `docs/MCP_PROXY.md`):**
   - Wrap any existing `stdio` (`--upstream`) or Streamable HTTP (`--upstream-url`) MCP server with zero upstream code changes.
   - Enforces tool allow/deny lists (exact & prefix globs), lexical `..` path-traversal protection (`allowed_path_prefixes`), per-tool & per-scope sliding-window rate limits, `Authorization` passthrough, and `Mcp-Session-Id` tracking.
3. **Policy as Code (`mcp-policy`, `docs/MCP_POLICY.md`):**
   - Added `omega-kernel mcp-policy` (`import`, `export`, `history`, `diff`, `rollback`, `audit`) supporting declarative JSON/TOML policies, SHA-256 checksums, line-by-line diffs, one-click rollback via monotonic versions, and chronological audit logging. Unsupervised automatic modification of production policies is explicitly prohibited.
4. **Multi-Tenant Isolation & Observability (`mcp-audit`, `docs/MCP_MULTI_TENANT_OBSERVABILITY.md`):**
   - Isolated state (`--state-dir`) and 60s sliding-window call quotas by `--team`, `--project`, and `--env`.
   - Added `--metrics-out` (`omega_mcp_proxy_*` Prometheus metrics), importable Grafana dashboard (`examples/observability/grafana/dashboards/omega-mcp-guard.json`), and `omega-kernel mcp-audit` query/CSV/JSON/JSONL export.
5. **Identity, Write-Ahead Durable Audit & HA Failover (`docs/MCP_HA_AND_AUTH.md`):**
   - Added API Key (`--api-key` / `--auth-config`) and optional OIDC (HS256 JWT + `userinfo` introspection) caller authentication.
   - Enforced write-ahead durable audit (`flush` + `sync_data` before returning any tool response).
   - Added `--lease-backend <etcd|consul>` to `mcp-serve` (`DEFAULT_LEASE_TTL = 15s`, failover bound `N = 30s`) with multi-process `SIGKILL` failover verification.
6. **Read-Only Cross-Server Unified View (`mcp-view`, `docs/MCP_VIEW.md`):**
   - Added `omega-kernel mcp-view` exposing a strictly read-only `GET /api/v1/summary` JSON API and `/` HTML overview page across all wrapped MCP servers (`POST`/`PUT`/`DELETE` return `405 Method Not Allowed`).

## Known Limitations

- **Legacy Split HTTP+SSE (2024-11-05 `GET /sse` + `POST /messages`):** `mcp-proxy` supports `stdio` and Streamable HTTP (`application/json` + `text/event-stream` responses); legacy two-endpoint background SSE servers are not supported.
- **Server-Initiated Requests (`sampling/createMessage`):** `mcp-proxy` focuses on standard `client -> server` tool invocation flows.
- **Control Plane Scope:** `mcp-view` is intentionally read-only (no web-based write/admin console, per project non-goals).
