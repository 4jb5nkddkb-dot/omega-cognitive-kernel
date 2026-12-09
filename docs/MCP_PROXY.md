# Omega MCP Guard — Proxy Mode (`mcp-proxy`)

Wrap **any** existing MCP Server with tool allow/deny policies, path-traversal protection, per-tool/per-scope rate limits, and JSONL audit logging—without changing a single line of the upstream server's code.

---

## Quick Start (One Command)

### 1. Wrap a Local `stdio` MCP Server (`@modelcontextprotocol/server-filesystem`)

```bash
omega-kernel mcp-proxy \
  --upstream "npx -y @modelcontextprotocol/server-filesystem /tmp/omega-sandbox" \
  --policy examples/mcp/proxy_policy_filesystem.toml \
  --mode shadow \
  --audit-log /tmp/omega-fs-audit.jsonl
```

*(Note: `@modelcontextprotocol/server-filesystem@2.4.2` prints a harmless `npm WARN EBADENGINE` on Node 22 while running normally.)*

### 2. Wrap a Remote Streamable HTTP MCP Server (GitHub Remote MCP Server)

```bash
# If gh CLI is already authenticated, you can reuse its token:
# export OMEGA_MCP_UPSTREAM_AUTH="Bearer $(gh auth token)"
export OMEGA_MCP_UPSTREAM_AUTH="Bearer <YOUR_GITHUB_TOKEN>"
omega-kernel mcp-proxy \
  --upstream-url "https://api.githubcopilot.com/mcp/" \
  --policy examples/mcp/proxy_policy_github.json \
  --mode shadow \
  --audit-log /tmp/omega-github-audit.jsonl
```

*(Note: include the `Bearer ` prefix in `OMEGA_MCP_UPSTREAM_AUTH`; otherwise GitHub returns `HTTP 400: Authorization header is badly formatted`.)*

> **Safe by default:** `--mode shadow` checks every tool call and records `shadow_would_block` in the audit log without interrupting your workflow. Switch to `--mode active` when you are ready to enforce hard blocks before requests reach the upstream server.

---

## Claude Desktop / Cursor Copy-Paste Config

```json
{
  "mcpServers": {
    "filesystem-guarded": {
      "command": "omega-kernel",
      "args": [
        "mcp-proxy",
        "--upstream", "npx -y @modelcontextprotocol/server-filesystem /tmp/omega-sandbox",
        "--policy", "/path/to/examples/mcp/proxy_policy_filesystem.toml",
        "--mode", "shadow",
        "--audit-log", "/tmp/omega-fs-audit.jsonl"
      ]
    }
  }
}
```

---

## Policy Format (TOML or JSON)

- `default_action`: `"allow"` (default) or `"deny"`.
- `allow_tools` / `deny_tools`: exact tool names or prefix globs (e.g. `"delete_*"`). `deny_tools` always takes precedence.
- `allowed_path_prefixes`: permitted directory prefixes for path-like arguments (`path`, `paths`, `file_path`, `source`, `destination`, `directory`, `root`, `target`). Lexical `..` traversal (such as `/tmp/safe/../etc/passwd`) is normalized and blocked.
- `max_calls_per_minute`: global per-tool 60-second sliding-window limit.
- `scopes.<name>`: group tools under tighter `deny_tools`, `allowed_path_prefixes`, or `max_calls_per_minute` rules.
- `forward_headers`: optional extra HTTP headers for `--upstream-url` (never logged).

---

## Transport Compatibility Matrix

| Transport | Flag | Status | Verified Capabilities & Known Limitations |
| --- | --- | --- | --- |
| **stdio (JSON-RPC 2.0 NDJSON)** | `--upstream "<cmd>"` | **Supported** | Transparent subprocess wrapping, `initialize` / `tools/list` / `tools/call` forwarding, notifications, tool/path/scope/rate policies, JSONL audit log. Verified in `tests/mcp_proxy_integration.rs` and compatible with `@modelcontextprotocol/server-filesystem`. |
| **Streamable HTTP (JSON & SSE responses)** | `--upstream-url "<url>"` | **Supported** | Forwards `Authorization` (`--auth-header` or `OMEGA_MCP_UPSTREAM_AUTH`), tracks and forwards `Mcp-Session-Id`, handles `application/json`, `text/event-stream` (`data:` frames), and `202 Accepted` notifications. Verified in `tests/mcp_proxy_integration.rs` for GitHub-style remote MCP endpoints. |
| **Legacy HTTP+SSE (2024-11-05 split `GET /sse` + `POST /messages`)** | — | **Not supported (Known Limitation)** | Legacy two-endpoint SSE servers that require a persistent background `GET /sse` stream separate from `POST /messages` are not supported in `v1.10.0`. Use `stdio` or a Streamable HTTP endpoint instead. |
| **Server-initiated sampling / unsolicited server requests** | — | **Known Limitation** | `v1.10.0` targets standard request/response `client -> server` tool invocation flows; server-initiated reverse JSON-RPC requests (`sampling/createMessage`) are not yet proxied. |
