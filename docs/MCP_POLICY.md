# Omega MCP Guard — Policy as Code (`mcp-policy`)

Manage declarative JSON and TOML guardrail policies with immutable version history, line-by-line diffs, one-click rollback, import/export, and chronological audit logging.

> **Governance Guarantee:** All automatic parameter adjustments remain opt-in, bounded, and reversible. **Unsupervised automatic modification of production policies is explicitly prohibited**—policy versions only advance via explicit `mcp-policy import` or `mcp-policy rollback` commands.

---

## Quick Workflow

### 1. Import a Declarative Policy (JSON or TOML)

```bash
omega-kernel mcp-policy import \
  --name prod-fs \
  --file examples/mcp/proxy_policy_filesystem.toml \
  --actor alice \
  --note "initial filesystem guardrails"
```

### 2. Inspect History & Diff Any Two Versions

```bash
omega-kernel mcp-policy history --name prod-fs
omega-kernel mcp-policy diff --name prod-fs --from 1 --to 2
```

### 3. One-Click Rollback to Any Historical Version

Rolling back never erases history—it creates a new monotonic version restoring the exact target snapshot and records a `rollback` event in the audit log:

```bash
omega-kernel mcp-policy rollback \
  --name prod-fs \
  --to 1 \
  --actor bob \
  --note "revert tight rate limit"
```

### 4. Export Policies & Chronological Audit Logs

```bash
# Export active policy as JSON or TOML
omega-kernel mcp-policy export --name prod-fs --format toml --out prod-fs.toml

# Export chronological policy audit events (optionally filtered by --name)
omega-kernel mcp-policy audit --name prod-fs --out prod-fs-audit.jsonl
```

---

## Use Managed Policies Directly in `mcp-proxy`

Point `omega-kernel mcp-proxy` to the active version of any managed policy with `--policy-name`:

```bash
omega-kernel mcp-proxy \
  --upstream "npx -y @modelcontextprotocol/server-filesystem /tmp/omega-sandbox" \
  --policy-name prod-fs \
  --mode shadow
```
