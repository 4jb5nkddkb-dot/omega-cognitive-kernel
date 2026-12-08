# 3-Minute MCP & Gateway Quickstart

> **New here?** Start with the streamlined, zero-jargon 5-minute guide in [`docs/MCP.md`](MCP.md) (with 3 built-in templates, copy-paste configs, and the 30-second demo). This page remains for legacy reference.

`omega-kernel mcp-serve` is a zero-dependency, single-binary JSON-RPC 2.0 Model Context Protocol (MCP) stdio server backed by Rust core `AdaptiveGuard`, `ScopedAdaptiveGuard`, and `AttributionTracker`.

## 1. Install the Binary

```bash
# With bundled SQLite WAL support (no system libsqlite3 needed):
cargo install omega-cognitive-kernel --features sqlite-bundled

# Or download prebuilt Linux / Windows binaries from GitHub Releases:
# https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/releases/latest
```

## 2. Connect to Claude Desktop or Cursor

### Claude Desktop (`claude_desktop_config.json`)

```json
{
  "mcpServers": {
    "omega-guard": {
      "command": "omega-kernel",
      "args": [
        "mcp-serve",
        "--state-dir", "/tmp/omega-mcp-scopes",
        "--state-dir-backend", "sqlite",
        "--mode", "shadow",
        "--baseline-json", "{\"max_concurrency\":4.0,\"retry_backoff_ms\":40.0}",
        "--bounds-json", "{\"max_concurrency\":{\"min\":1.0,\"max\":8.0,\"max_step_delta\":2.0}}"
      ]
    }
  }
}
```

### Cursor (`.cursor/mcp.json`)

```json
{
  "mcpServers": {
    "omega-guard": {
      "command": "omega-kernel",
      "args": [
        "mcp-serve",
        "--state-dir", ".omega/mcp-scopes",
        "--mode", "shadow"
      ]
    }
  }
}
```

> **Safety default:** Start with `--mode shadow` to log candidate proposals without mutating parameters. Switch to `--mode active` (or register individual scopes with `"mode": "active"`) once you have validated bounds and settlement behavior.

## 3. Exposed MCP Tools (8 Tools)

| Tool | Purpose |
| :--- | :--- |
| `omega_guard_register_scope` | Register or reload an isolated route/tool scope under `--state-dir` with optional per-scope `mode`, `baseline_params`, and `bounds`. |
| `omega_guard_scopes` | List all registered scopes in deterministic sorted order. |
| `omega_guard_status` | Inspect confirmed policy, mode, revision, pending proposal, and record counts (single scope or all scopes). |
| `omega_guard_classify` | Classify `(error, sensor_confidence, input_valid)` into `none`/`sensor`/`model`/`input` and advance the `shan`/`not_shan` hysteresis streak tracker. |
| `omega_guard_propose` | Propose bounded parameter changes (fail-closed by default, or clamped when `clamp: true`). |
| `omega_guard_record_outcome` | Settle a previously applied `proposal_id` with `(reward, error_delta, risk_delta)` or `unknown: true`. |
| `omega_guard_recommend_recovery` | Generate a monotonic versioned recovery snapshot targeting baseline or custom parameters. |
| `omega_guard_metrics` | Export Prometheus exposition text (aggregated with `scope="..."` labels in `--state-dir` mode). |

## 4. Recommended Closed-Loop Pattern

1. Call `omega_guard_classify` with your observed error and sensor confidence.
2. Ignore `sensor` and `input` faults (do not tighten model/gateway parameters for upstream telemetry noise).
3. When attribution is `model` and `regime == "not_shan"`, call `omega_guard_propose` with `clamp: true`.
4. After observing the next window, call `omega_guard_record_outcome` to settle the proposal.
5. Scrape `omega_guard_metrics` into Prometheus / Grafana (`omega_adaptive_param{scope="openai",name="max_concurrency"}`).

## 5. Python Async Gateway Middleware

For Python services (FastAPI / aiohttp / Starlette / custom async agents), see [`examples/python/async_gateway_middleware.py`](../examples/python/async_gateway_middleware.py) combining `ScopedAdaptiveGuard` and `AttributionTracker` with zero external dependencies.
