# Omega MCP Guard — Read-Only Unified View (`mcp-view`)

Aggregate tool invocations, policy hits, tenant totals, and managed policy versions across **all** wrapped MCP servers into a single read-only HTTP summary API and HTML overview page.

> **Read-Only Guarantee:** `mcp-view` exposes only `GET`/`HEAD` endpoints (`/api/v1/summary` and `/`). Any `POST`/`PUT`/`DELETE`/`PATCH` request returns `405 Method Not Allowed`—there are zero write or admin mutation endpoints.

---

## Launch the Read-Only Control Plane

```bash
omega-kernel mcp-view \
  --audit-dir /var/log/omega/audits \
  --policy-dir .omega/mcp-policies \
  --listen 127.0.0.1:8787
```

- **Summary Page:** `http://127.0.0.1:8787/`
- **JSON Aggregation API:** `http://127.0.0.1:8787/api/v1/summary`

## One-Shot CLI / Static Export

```bash
# Print aggregated JSON summary and exit
omega-kernel mcp-view --audit-dir /var/log/omega/audits --once-json

# Export static HTML summary page
omega-kernel mcp-view --audit-dir /var/log/omega/audits --html-out summary.html
```
