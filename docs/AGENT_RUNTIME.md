# Omega Agent Runtime (`v3.0+` / `v6.0.0`)

`omega-kernel daemon` brings **Omega Cognitive Kernel** from a passive safety gatekeeper into a persistent, event-driven autonomous agent runtime while keeping every outbound MCP tool call under Gatekeeper policies, `PositiveCharter` constitutional checks, `SelfModel` reliability tracking, bounded adaptive valves, hard step/token circuit breakers, and `fsync` write-ahead audit logs.

> **Looking for the `v6.0.0` Bounded Autonomous Agent CLI (`omega-agent`)?** See [`ROADMAP_v6.0.md`](ROADMAP_v6.0.md) and [`CONTRACTS_v6.0.md`](CONTRACTS_v6.0.md) for `L2BoundedReversible` autonomy, `PlanGraph` dynamic replanning, `WorldState` drift detection, `HybridMemoryStore`, `omega-agent fix-repo` / `top` / `collab-serve`, and Python `AgentRuntimeV6`. For the historical `v3.0` daemon runtime milestones, see [Omega Agent Runtime Roadmap](../projects/v3.0-agent-runtime/ROADMAP.md).

## Quickstart (30 Seconds)

Install the prebuilt Linux `x86_64` binary (or build from source with `cargo install omega-cognitive-kernel --locked`):

```bash
curl -fsSL https://raw.githubusercontent.com/4jb5nkddkb-dot/omega-cognitive-kernel/main/scripts/install.sh | bash
```

Run a single heartbeat cycle in local dry-run mode (no API key required) and inspect the persisted status:

```bash
omega-kernel daemon --state-dir .omega-runtime --once
omega-kernel runtime status --state-dir .omega-runtime --json
```

Start the foreground daemon loop with a 30-second heartbeat and explicit hard budgets:

```bash
omega-kernel daemon \
  --state-dir .omega-runtime \
  --foreground \
  --heartbeat-secs 30 \
  --max-steps 16 \
  --max-tokens 64000 \
  --timeout-ms 60000
```

For Ubuntu `systemd` + Cgroups v2 deployment and live terminal monitoring:

```bash
omega-kernel init --os-profile ubuntu --state-dir /var/lib/omega-runtime
omega-kernel top --state-dir .omega-runtime
```

When compiled with `--features sqlite-bundled` (or `--features sqlite`), the daemon stores its task queue in `<state_dir>/runtime_tasks.sqlite` (WAL mode + `PRAGMA synchronous = FULL`) and automatically recovers interrupted `running` tasks back to `queued` on restart.

## Declarative Daemon Configuration (`runtime.toml`)

Models are decoupled behind the `ModelProvider` trait: point `base_url` at a local Ollama/vLLM server or any hosted OpenAI-compatible API without changing your state, audit logs, or MCP tools.

- **API Key Resolution:** If `[model].api_key` is omitted or empty, `omega-kernel daemon` automatically checks `OMEGA_MODEL_API_KEY` and then `OPENAI_API_KEY` (unauthenticated local endpoints like Ollama work without setting either).
- **MCP Tool Auto-Discovery:** At startup, `omega-kernel daemon` automatically queries each configured `[[mcp_servers]]` via JSON-RPC `tools/list`, filters discovered tools through `McpServerPolicy`, and merges them with any explicit `[[tools]]` overrides.

```toml
state_dir = ".omega-runtime"
heartbeat_interval_secs = 30
max_steps = 12
max_tokens = 32000
wall_clock_timeout_ms = 45000
encrypt_state = false
system_prompt = "You are Omega Agent Runtime. Operate strictly within tool policies."

[model]
base_url = "http://127.0.0.1:11434/v1"
model = "qwen2.5:14b"
timeout_secs = 30

[[mcp_servers]]
[mcp_servers.policy]
server_name = "notes"
allowed_tools = ["search", "summarize"]
denied_tools = ["delete_all"]
max_calls_per_minute = 30
adaptive_valve_min = 5
adaptive_valve_step = 5
error_threshold = 3

[mcp_servers.transport]
kind = "streamable_http"
url = "http://127.0.0.1:8080/mcp"
```

Run with the configuration file:

```bash
omega-kernel daemon --daemon-config runtime.toml --foreground
```

## Safety & Portability Guarantees

- **Hard Circuit Breakers (`StepBudget`):** Every task is bounded by `max_steps`, `max_tokens`, and `wall_clock_timeout_ms`; exceeding any limit transitions the task to `tripped` immediately.
- **Constitutional & Metacognitive Guards (`PositiveCharter` & `SelfModel`):** Enforces anti-self-modification, least-privilege, human sovereignty, and truthful reporting, while dynamically tightening degraded tools to HITL approval.
- **Fail-Closed Write-Ahead Audit:** Outbound MCP invocations seal an `fsync` JSONL record in `<state_dir>/mcp_audit.jsonl` before executing the downstream tool.
- **Zero `no_std` / MSRV Regression:** Core kernel layers (`src/l0/`, `src/orchestrator.rs`, `src/adaptive/`) remain strictly `no_std` + Rust `1.89` MSRV compatible.
- **Unified Observability:** Pair `<state_dir>/mcp_audit.jsonl` with [MCP Proxy](MCP_PROXY.md) and [MCP View](MCP_VIEW.md) to inspect all outbound tool traffic in one read-only control plane.
