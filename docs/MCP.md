# Omega MCP Guard — 5-Minute Guide

**Omega MCP Guard** puts hard safety limits, an audit trail, and instant rollback in front of AI agent parameter changes and tool budgets—running as a single local binary with zero external dependencies.

![Omega MCP Guard 30-second before/after demo](assets/mcp-guard-30s-demo.gif)

---

## Why Use It

When an AI agent adjusts rate limits, concurrency, retries, or tool budgets on its own, one noisy spike can make it jump from `4` to `500` and take down an upstream service.

Omega MCP Guard enforces three simple rules:
1. **Safe by default (`shadow` mode):** Logs and checks every proposed change without modifying live settings until you explicitly opt in.
2. **Hard limits when active (`active` mode):** Rejects out-of-range jumps—or clamps them to a small step per change—so nothing ever spirals out of control.
3. **Always reversible:** Every change is recorded and can be rolled back to a known-good baseline in one call.

---

## 5-Minute Quickstart

### Step 1: Install the Binary (~1 min)

Download a prebuilt Linux or Windows binary from [GitHub Releases](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/releases/latest) (no Rust toolchain required), or install with Cargo:

```powershell
# Windows (PowerShell, no Rust/Cargo required)
Invoke-WebRequest -Uri "https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/releases/latest/download/omega-kernel-windows-x86_64.exe" -OutFile "omega-kernel.exe"
.\omega-kernel.exe --version
```

```bash
# Linux / macOS with Rust/Cargo installed
cargo install omega-cognitive-kernel --locked
```

Verify the 3 built-in templates:

```bash
omega-kernel mcp-serve --list-templates
```

### Step 2: Pick One of the 3 Built-In Templates (~1 min)

No hand-written JSON required—pick the preset closest to your workload:

| Template | Best For | Safe Baseline | Enforced Limits (per change) |
| --- | --- | --- | --- |
| `api-gateway` | LLM / API gateway concurrency & timeouts | `max_concurrency: 4`, `retry_backoff_ms: 100`, `timeout_ms: 5000` | `max_concurrency` `1–16` (max step `±2`), `retry_backoff_ms` `50–2000` (`±200`), `timeout_ms` `1000–30000` (`±2000`) |
| `agent-tools` | AI agent tool-call rate & batch budgets | `max_calls_per_min: 20`, `max_batch_size: 5`, `cooldown_ms: 250` | `max_calls_per_min` `2–60` (`±10`), `max_batch_size` `1–10` (`±2`), `cooldown_ms` `100–5000` (`±500`) |
| `strict-safe` | High-sensitivity production workloads | `max_concurrency: 2`, `max_retries: 1`, `error_budget_ratio: 0.02` | `max_concurrency` `1–4` (`±1`), `max_retries` `0–3` (`±1`), `error_budget_ratio` `0.005–0.05` (`±0.01`) |

### Step 3: Paste into Claude Desktop or Cursor (~1 min)

**Claude Desktop** (`claude_desktop_config.json`, also saved in [`examples/mcp/claude_desktop_config.json`](../examples/mcp/claude_desktop_config.json)):

```json
{
  "mcpServers": {
    "omega-guard": {
      "command": "omega-kernel",
      "args": [
        "mcp-serve",
        "--template", "api-gateway",
        "--mode", "shadow",
        "--state-dir", "/tmp/omega-mcp-guard"
      ]
    }
  }
}
```

**Cursor** (`.cursor/mcp.json`, also saved in [`examples/mcp/cursor_mcp.json`](../examples/mcp/cursor_mcp.json)):

```json
{
  "mcpServers": {
    "omega-guard": {
      "command": "omega-kernel",
      "args": [
        "mcp-serve",
        "--template", "agent-tools",
        "--mode", "shadow",
        "--state-dir", ".omega/mcp-guard"
      ]
    }
  }
}
```

### Step 4: Trigger Your First Block (~1 min)

Run the 30-second before/after demo locally to see a live block, a clamped adjustment, and a rollback:

```bash
# Inside a cloned omega-cognitive-kernel repo:
python3 examples/mcp/demo_30s.py

# Or run directly without cloning the repo:
curl -fsSL https://raw.githubusercontent.com/4jb5nkddkb-dot/omega-cognitive-kernel/main/examples/mcp/demo_30s.py | python3 -
```

Or ask Claude / Cursor directly:
> *"Use `omega_guard_propose` to set `max_concurrency` to `500`."*

Omega MCP Guard rejects the out-of-bounds jump immediately and keeps your live setting at `4.0`.

---

## Safe Lifecycle: Shadow → Active → Rollback

### 1. Start in Shadow Mode (Default)
`--mode shadow` is the default whenever you launch `omega-kernel mcp-serve`. Candidate changes are checked and recorded, **never** applied to live settings.

### 2. Switch to Active Mode
Once you have confirmed the limits match your service, change `--mode shadow` to `--mode active` in your config:

```json
"args": ["mcp-serve", "--template", "api-gateway", "--mode", "active", "--state-dir", "/tmp/omega-mcp-guard"]
```

In `active` mode:
- Calling `omega_guard_propose` without `clamp: true` **blocks** any out-of-range value.
- Calling `omega_guard_propose` with `"clamp": true` **caps** the change to the template's max step (for example, `4 → 500` becomes `4 → 6`).
- After observing the result, call `omega_guard_record_outcome` so the guard records whether the change helped or hurt.

### 3. Instant Rollback
Need to revert immediately?
- **Via MCP tool:** Call `omega_guard_recommend_recovery` with your target baseline (for example `{"max_concurrency": 4.0}`) to generate a versioned recovery snapshot.
- **Via config:** Switch `--mode active` back to `--mode shadow` (or `--mode keep`) to freeze all further automatic changes immediately.

---

## MCP Tools Reference

| Tool | What It Does |
| --- | --- |
| `omega_guard_status` | Show current mode (`shadow`/`active`/`keep`), confirmed settings, and pending proposals. |
| `omega_guard_propose` | Propose a parameter change. Blocks unsafe jumps by default, or clamps to safe step limits when `clamp: true`. |
| `omega_guard_record_outcome` | Record whether an applied change improved or worsened behavior (`reward`, `error_delta`, `risk_delta`). |
| `omega_guard_recommend_recovery` | Generate a safe rollback snapshot targeting your baseline or custom values. |
| `omega_guard_register_scope` | Add an isolated scope (for example, one per upstream API or tool) when using `--state-dir`. |
| `omega_guard_scopes` | List all configured scopes. |
| `omega_guard_classify` | Check whether an error spike looks like upstream noise or a real degradation before proposing changes. |
| `omega_guard_metrics` | Export Prometheus metrics for dashboards and alerts. |

---

## Need Custom Limits or SQLite Storage?

- **Override template values:** Combine `--template api-gateway` with `--baseline-json` or `--bounds-json` to tweak specific parameters.
- **SQLite storage:** Install with `--features sqlite-bundled` and pass `--state-dir-backend sqlite` for multi-scope SQLite WAL persistence.
- **Python middleware:** See [`examples/python/async_gateway_middleware.py`](../examples/python/async_gateway_middleware.py).
