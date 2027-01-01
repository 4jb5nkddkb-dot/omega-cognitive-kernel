# Omega Cognitive Kernel

**Bounded, auditable adaptive guardrails for AI agents, API gateways, and rate-limited services — in Rust, Python, and single-binary MCP.**

Instead of retraining models, hardcoding static limits, or writing ad-hoc `if 429` scripts, Omega puts runtime knobs (`max_concurrency`, `retry_backoff_ms`, risk caps) behind a deterministic, fail-closed state machine with hard bounds, error attribution, crash-safe persistence, and Prometheus observability:

- **Hard safety bounds (`ParameterBound`):** Fail-closed `[min, max]` and `max_step_delta` clamping, safe `Shadow` default, and monotonic rollback snapshots.
- **Error attribution & anti-flap (`AttributionTracker`):** Separates `Sensor` / `Model` / `Input` faults with `Shan`/`NotShan` hysteresis (default: 2 consecutive unhealthy observations before entering `not_shan`) so a single noisy sample does not trigger throttling.
- **Multi-route isolation & SQLite WAL (`ScopedAdaptiveGuard` + `omega-kernel mcp-serve`):** Govern independent upstream routes (`openai`, `github_api`, etc.) in one process or single-binary MCP server with aggregated `scope="..."` Prometheus metrics.
- **Zero GPU, `no_std` + WASM + Python 3.10–3.15:** Microsecond Rust core with thread-safe PyO3 bindings, PEP 561 stubs, and full audit replay.

---

## Benchmark & Demo

The dual-brain benchmark (10 tasks / 20 steps, deterministic offline simulation with modeled cost/latency) lives in [`docs/BENCHMARK_DUAL_BRAIN.md`](docs/BENCHMARK_DUAL_BRAIN.md), together with its reproduction command (`cargo run --locked --release --features computer-use --example dual_brain_benchmark`), its fixed modeled assumptions, and an explicit statement of what it does not prove. The numbers are a mechanics demo of the routing logic — not measurements of real LLM traffic. The demo GIF below is from the `v4.4.0` era; the current release is `v10.0.0` (see "Why Omega?" and the release notes).

![Omega Cognitive Kernel v4.4.0 Benchmark Demo](docs/assets/omega-v440-demo.gif)

---

## Omega Gatekeeper (Unified Control Plane & Multi-Channel Guardrails)

Instead of competing as yet another agent framework, **Omega Cognitive Kernel** acts as a single deterministic + bounded-adaptive **Gatekeeper** sitting in front of AI agents, APIs, and scripts:

- **MCP Channel:** [`docs/MCP.md`](docs/MCP.md) & [`docs/MCP_PROXY.md`](docs/MCP_PROXY.md) (`mcp-serve`, `mcp-proxy` with `--adaptive-valve` & `--encrypt-state`)
- **Python Channel:** [`docs/PYTHON_GATEKEEPER.md`](docs/PYTHON_GATEKEEPER.md) (`pip install omega-cognitive-kernel`, 3-line `AdaptiveGuard`)
- **Unified Control Plane:** [`docs/MCP_VIEW.md`](docs/MCP_VIEW.md) (`omega-kernel mcp-view` — single read-only view across all channels)
- **Autonomous Agent Runtime (`v3.0.0+`):** [`docs/AGENT_RUNTIME.md`](docs/AGENT_RUNTIME.md) (`omega-kernel daemon`, `init --os-profile ubuntu` with hardened [`deploy/systemd/omega-daemon.service`](deploy/systemd/omega-daemon.service), `omega-kernel top`, `approvals`, model-agnostic memory, causal `TraceLog`, and Python `RuntimeController`)
- **Bounded Autonomous Agent Workspace (`v10.0.0`):** [`docs/ROADMAP_v6.0.md`](docs/ROADMAP_v6.0.md), [`docs/CONTRACTS_v6.0.md`](docs/CONTRACTS_v6.0.md), [`docs/BENCHMARK_REPO_FIX.md`](docs/BENCHMARK_REPO_FIX.md) & [`docs/BENCHMARK_MULTILANG.md`](docs/BENCHMARK_MULTILANG.md) (standalone `omega-agent` or unified `omega-kernel agent <contract|autonomy-check|plan-validate|fix-repo|react-fix|multi-role-fix|ci-autofix|eval|eval-compare|repo-config|agent-card|resume|world-inspect|memory-consolidate|top|collab-serve>`, auto-discovered `AGENTS.md`/`SKILL.md`/`.mcp.json`, Dual-Model Intelligent Cascade & controlled multi-turn ReAct tool loop, isolated benchmark harness, deterministic Coder -> Auditor -> Verifier orchestration, A2A `v0.2.5` discovery, desktop GUI `Omega Studio` in `omega-dashboard`, and Python `AgentRuntimeV6`/`AgentRuntimeV7`)

---

## 60-Second Quickstart

### Python (`pip install omega-cognitive-kernel`)

```python
import omega_cognitive_kernel_python as ok

mgr = ok.ScopedAdaptiveGuard("./omega-scopes")
mgr.register(
    "openai",
    {"max_concurrency": 8.0, "retry_backoff_ms": 40.0},
    mode="shadow",  # recommended safe start: proposals are recorded, not applied
    bounds={"max_concurrency": {"min": 1.0, "max": 12.0, "max_step_delta": 2.0}},
)
tracker = ok.AttributionTracker(min_sensor_confidence=0.5, healthy_error_threshold=0.35)

# Sensor noise (low confidence) is ignored. Sustained model/upstream overload must
# persist for `enter_not_shan_streak` (default 2) consecutive observations before the
# regime flips to `not_shan` — a single noisy sample never tightens limits.
tracker.observe(error=0.75, sensor_confidence=0.95)  # 1st unhealthy sample: still `shan`
snap = tracker.observe(error=0.75, sensor_confidence=0.95)  # 2nd: regime becomes `not_shan`
if snap["attribution"] == "model" and snap["regime"] == "not_shan":
    # Shadow mode records the proposal without applying it; switch the scope to
    # mode="active" (via register) to apply. With clamp=True the step limit applies:
    step = mgr.propose_and_apply("openai", {"max_concurrency": 4.0}, clamp=True)  # clamped to 6.0
    mgr.record_outcome("openai", step["proposal_id"], reward=0.75, error_delta=0.05)

print(mgr.to_prometheus_text())  # exports omega_adaptive_param{scope="openai",...}
```

### Prebuilt Binaries (`linux-x86_64` / `linux-aarch64` / `macos-arm64`, SHA-256 Verification Required)

```bash
curl -fsSL https://raw.githubusercontent.com/4jb5nkddkb-dot/omega-cognitive-kernel/main/scripts/install.sh | bash
```

The installer requires a matching SHA-256 checksum and stops before extracting the archive if the checksum is missing or does not match. Local archives must provide `OMEGA_EXPECTED_SHA256` or `OMEGA_CHECKSUMS_FILE`. Only the explicit opt-out `OMEGA_REQUIRE_SHA256=0` allows installation without a missing checksum, and it prints a warning; a checksum mismatch always stops installation.

Release binaries also carry a signed SLSA build provenance attestation (see [`RELEASING.md`](RELEASING.md)). To verify that a downloaded archive was built by this repository's release workflow from the tagged source, run:

```bash
gh attestation verify omega-kernel-linux-x86_64.tar.gz \
  --repo 4jb5nkddkb-dot/omega-cognitive-kernel
```

### More Ways to Run in 3 Minutes

- **3-Minute Dual-Track Walkthrough (Track A MCP Proxy & Track B Control Panel):** [`docs/THREE_MINUTE_QUICKSTART.md`](docs/THREE_MINUTE_QUICKSTART.md) (`omega-kernel panel --open --sandbox` + `/sandbox` Alaya macro replay & ARM64 guide [`docs/ARM64_DISTRIBUTION.md`](docs/ARM64_DISTRIBUTION.md)).
- **Claude Desktop / Cursor MCP Server (single binary):** [`docs/MCP_QUICKSTART.md`](docs/MCP_QUICKSTART.md) (JSON & SQLite WAL `--state-dir-backend sqlite`, 8 MCP tools).
- **Live Prometheus + Grafana Dashboard (`docker compose up`):** [`examples/observability/README.md`](examples/observability/README.md).
- **Async Multi-Upstream Gateway Middleware:** [`examples/python/async_gateway_middleware.py`](examples/python/async_gateway_middleware.py).
- **Live HTTP 429 Comparison (`Shadow` vs `Active`):** [`examples/python/http_rate_limit_guard.py`](examples/python/http_rate_limit_guard.py).
- **Rust Crate (`cargo add omega-cognitive-kernel`):** [`examples/adaptive_v1_host.rs`](examples/adaptive_v1_host.rs) and [`docs/INTEGRATING.md`](docs/INTEGRATING.md).

### Agent Execution and Deployment Safety

Agent repository tests and synthesized code run in `strict` sandbox mode by default. This selects Linux Bubblewrap, macOS Seatbelt, or Docker and refuses to execute if no hard sandbox is available. Set `--sandbox host` (Python: `sandbox_mode="host"`) to run directly on the host, or `--sandbox auto` (Python: `sandbox_mode="auto"`) to allow fallback to the host. Both options print a warning to stderr when executing unisolated code. Previously saved dashboard preferences and queued fleet jobs retain their recorded sandbox modes; review them when upgrading. L4 unattended mode continues to require a hard sandbox with network access disabled.

Before deploying to a real environment, pin a specific release version (`OMEGA_VERSION=vX.Y.Z`) or commit, start in Shadow mode, and validate with real traffic before enabling active changes. Fleet HMAC authentication does not encrypt traffic; use TLS or an encrypted private network for communication between hosts.

## Which API should I use?

| API Surface | Best For | Mode / Safety Default | Empirical Status |
| :--- | :--- | :--- | :--- |
| **`AdaptiveGuard` / `ScopedAdaptiveGuard` + `AttributionTracker`** (Rust / Python / MCP) | **Recommended starting point for supervised production pilots** (Shadow first, then Active after validation; see [`SECURITY_BOUNDARIES.md`](SECURITY_BOUNDARIES.md) — not for unattended safety-critical use without independent review): single or multi-route rate-limited APIs, gateways, and agent tool loops with `ParameterBound` clamping, `Sensor`/`Model`/`Input` attribution, SQLite WAL, and `scope="..."` Prometheus metrics | Explicit `keep`, `shadow`, or `active` | Backed by Adaptive Protocol v1 ([`docs/ADAPTIVE_V1.md`](docs/ADAPTIVE_V1.md)) |
| **`DurableAdaptiveSession` / `AdaptiveSession`** (Rust / Python) | Low-level host integration needing caller-supplied idempotency keys, exact full-snapshot receipts, and schema v7 persistence | `Keep` / `Shadow` by default; `Active` requires opt-in | Stable v1 protocol contract ([`docs/ADAPTIVE_V1.md`](docs/ADAPTIVE_V1.md)) |
| **`ClosedLoopSession`** (Rust / Python) | Preset-driven external telemetry loop (`PolicySchema` multi-parameter clamping + checkpoint rollback) | Preset-configured (`steady_prior`, `control_plane`, etc.) | Verified by `tests/closed_loop_matrix.rs` |
| **`Kernel<O, D, E>`** (Rust / Python) | Research & embedded `no_std` / `wasm32` L0/L1/L2 observer-predictor-decision-executor simulations | L1 disabled by default; L2 opt-out | Ordinary L2 bandit benchmark has not shown reproducible gain ([`docs/L2_BENCHMARK.md`](docs/L2_BENCHMARK.md)) |

## Why Omega?

Adaptive systems often require retraining/fine-tuning or allow unrestricted code changes that are difficult to inspect and reverse. Omega takes a narrower approach: online adaptation is expressed as bounded `RuleEffect` data and validated `L2Policy` snapshots, persisted as cognitive state, and exposed through audit and replay surfaces.

The latest release is `v10.0.0` (Bounded Autonomous Agent workspace — `omega-cognitive-core`, `omega-cognitive-agent`, `omega-cognitive-cli`, and `omega-cognitive-kernel` — defaulting to `L2BoundedReversible` with signed `L3`/`L4` `AutonomyLease`, durable `PlanGraph` DAG planning & Verifier-gated local replanning, tiered `ReasoningRouter`, explicit multimodal `WorldState` drift detection, hybrid BM25 + dense vector RRF memory & Alaya v6 `ParameterizedSkill` distillation, active `ToolRegistry`/`SkillSynthesizer`, authenticated HTTP+SSE collaboration protocol, Python `AgentRuntimeV6`, and comprehensive P0/P1 security hardening — see [`docs/ROADMAP_v6.0.md`](docs/ROADMAP_v6.0.md) and [`docs/CONTRACTS_v6.0.md`](docs/CONTRACTS_v6.0.md)). Check the linked package registries and Releases page for published artifacts and checksums.

## Project roadmap

See [`ROADMAP.md`](ROADMAP.md), the `v10.0.0` Bounded Autonomous Agent roadmap in [`docs/ROADMAP_v6.0.md`](docs/ROADMAP_v6.0.md), and the frozen contracts in [`docs/CONTRACTS_v6.0.md`](docs/CONTRACTS_v6.0.md).

## Core concepts

> **中文用户：** 核心概念的中文对照说明请见 [`docs/CORE_CONCEPTS_ZH.md`](docs/CORE_CONCEPTS_ZH.md)。

### L0: world interaction

`L0WorldLayer` connects an observer, predictor, decision maker, executor, memory facade, and learner. Each step follows this sequence:

```text
observe
  -> retrieve cases, strategies, CAS state, and current RuleEffect
  -> predict
  -> decide under constraints
  -> execute
  -> compute prediction error
  -> update case/strategy/CAS memory
```

The default implementation uses `MultiModalObserver`, `ModelBasedPredictor`, `ConstrainedDecisionMaker`, and `SandboxedExecutor`. Integrators can inject custom observer, decision maker, and executor implementations through `Kernel<O, D, E>`. `BanditKernel` and `Kernel::with_bandit_ucb(path)` provide a standard UCB decision maker for two-armed bandit tasks; see [`docs/STANDARD_BANDIT.md`](docs/STANDARD_BANDIT.md).

### L1: discrete cognitive patches

L1 distills a trajectory and reflects a candidate `CognitivePatch`. When `self_modify_enabled` is enabled, the candidate is sanitized, validated by `CodeSandbox`, committed to the versioned store, and installed as the active `RuleEffect`. A cooldown prevents immediate repeated patching.

L1 is disabled by default. The patch metadata may contain descriptive code and expected-effect text, but the behavior-changing surface is the structured `RuleEffect`, not executable patch code.

`CodeSandbox` performs only static rule checks, forbidden-keyword checks, and `RuleEffect` bound checks (it does not compile or execute arbitrary code). When `l1_shadow_mode` is enabled, L1 runs dry-run validation (validating and emitting `patch_id` without mutating `cognitive_effect`). When L2 is in active intervention, defensive mode, or rollback cooldown, L2 holds write arbitration priority (`blocks_l1_write`). In addition, `OmegaOrchestrator::run_once` integrates L1 consequence observation and automatic rollback.

### L2: bounded meta-modulation

L2 evaluates meta-metrics and can detect a fixed-point regime. When its alignment score, cooldown, defensive-mode, and consequence-stability checks allow a commit, it queues an immutable `L2Policy` expert/KL prior for the next L0 decision. L0 dwell, margin, and safety checks still apply. L2 also retains rollback/consequence state and accepts reward/error/risk feedback through `observe_l2_consequence`.

L2 is an independent channel and **enabled by default**; L1 self-modification remains disabled. To freeze all policy mutation, disable both gates. Use `set_l2_enabled(false)` for a monitoring-only baseline and `set_l2_enabled(true)` to re-enable bounded interventions. Benchmark results do not by themselves establish effectiveness across other tasks. See [`docs/L2_BENCHMARK.md`](docs/L2_BENCHMARK.md).

## Installation

### Use the Rust libraries (`v10.0.0` workspace)

For the published root facade crate (or individual workspace layers):

```bash
cargo add omega-cognitive-kernel
# Or depend on a specific v6.0 workspace crate:
# cargo add omega-cognitive-core   # no_std + alloc contracts, crypto, anti-drift core (lib: omega_core)
# cargo add omega-cognitive-agent  # Bounded Autonomous Agent engine (lib: omega_agent)
# cargo add omega-cognitive-cli    # v6.0 agent CLI library & omega-agent binary (lib: omega_cli)
```

To use an unreleased local checkout while developing, add a path dependency:

```toml
[dependencies]
omega-cognitive-kernel = { path = "/path/to/omega-cognitive-kernel" }
```

### Install the CLIs from a checkout

Run from the repository root:

```bash
# Root gatekeeper / runtime CLI (omega-kernel)
cargo install --path . --locked
# Standalone v6.0 Bounded Autonomous Agent CLI (omega-agent)
cargo install --path crates/omega-cli --locked
# Optional desktop operator dashboard (requires Rust 1.95+)
cargo install --path . --locked --features gui --bin omega-dashboard
```

For a reproducible remote source installation, use `--git <repository-url> --rev <verified-full-commit>` rather than an unpublished tag. Check the [Releases](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/releases) page for published binaries and the [crates.io package](https://crates.io/crates/omega-cognitive-kernel) (`v10.0.0`) for the latest published release.

### Python bindings

```bash
python -m pip install omega-cognitive-kernel
```

The Python bindings support CPython 3.10–3.15; each version is included in the CI and release wheel matrices. The package minimum remains Python 3.10.

The binding module (`omega_cognitive_kernel_python`) exposes `AgentRuntimeV6`, `v6_contract_manifest()`, `AdaptiveGuard`, `ScopedAdaptiveGuard`, `AttributionTracker`, `RuntimeController`, `DualBrainController`, `Kernel`, `ClosedLoopSession`, `AdaptiveSession`, `AuditLog`, and `CheckpointStore` through PyO3 with PEP 561 `.pyi` stubs. See [`bindings/python/PYTHON_README.md`](bindings/python/PYTHON_README.md) for development and testing instructions.

### Choosing a closed-loop preset

All 7 `(L0, L1, L2)` closed-loop presets can be selected via CLI (`--preset`) or Python (`ClosedLoopSession`):

| Preset (`CLI` / `Python`) | `(L0, L1, L2)` | Best For |
| :--- | :---: | :--- |
| `deterministic` | `(1, 0, 0)` | Baseline control group / deterministic edge runtime |
| `hot-patcher` / `hot_patcher` | `(0, 1, 0)` | External service hot-patcher without meta-layer overhead |
| `meta-guard` / `meta_guard` | `(0, 0, 1)` | Macro regime supervisor / safety monitor for external systems |
| `fast-adapt` / `fast_adapt` | `(1, 1, 0)` | Lightweight local fast-adaptation experiments |
| `steady-prior` / `steady_prior` | `(1, 0, 1)` | Production default for stable adaptive agents |
| `control-plane` / `control_plane` | `(0, 1, 1)` | External LLM agent / microservice policy control plane |
| `full-kernel` / `full_kernel` | `(1, 1, 1)` | Autonomous end-to-end adaptive kernel |

Run `omega-kernel benchmark-loops --scenario shift --steps 24 --json` for reproducible 7-mode closed-loop comparisons, and explore runnable examples: [`examples/python/llm_agent_guard.py`](examples/python/llm_agent_guard.py), [`examples/python/service_policy_adapter.py`](examples/python/service_policy_adapter.py), and [`examples/external_control_plane.rs`](examples/external_control_plane.rs).

### Adaptive Kernel Protocol v1 (`Stable v1`)

For hosts requiring strict request idempotency, full-snapshot application receipts, outcome attribution, and monotonic recovery versions, use `DurableAdaptiveSession` (Rust, `src/adaptive/`) or `AdaptiveSession` (Python). Defaults remain `Keep` (non-mutating), `Shadow` proposals are non-executable, and `Active` requires explicit opt-in. See [`docs/ADAPTIVE_V1.md`](docs/ADAPTIVE_V1.md) and reference hosts [`examples/adaptive_v1_host.rs`](examples/adaptive_v1_host.rs) / [`examples/python/adaptive_v1_host.py`](examples/python/adaptive_v1_host.py).

## Quick start

The following commands run the default CLI from a checkout. The demo uses an isolated temporary state directory; normal runtime commands use `.omega/state.json` unless an explicit state path is supplied.

```bash
# Run an isolated demonstration.
cargo run --release --bin omega-kernel -- demo

# Run 20 steps against the default state path.
cargo run --release --bin omega-kernel -- run --steps 20

# Inspect human-readable or machine-readable status.
cargo run --release --bin omega-kernel -- status
cargo run --release --bin omega-kernel -- status --json

# Inspect the append-only audit log.
cargo run --release --bin omega-kernel -- audit --summary

# Replay the last 15 trajectory rows without re-running the world.
cargo run --release --bin omega-kernel -- replay --tail 15

# Run the L2 benchmark and emit JSON.
cargo run --release --bin omega-kernel -- benchmark-l2 --runs 20 --json
# Independent L0 / L1-only / L2-only / L1+L2 factorial comparison
cargo run --release --bin omega-kernel -- benchmark-l1l2 --runs 20 --json
# Fixed four-scenario L2 gain matrix with discovery and validation seeds
cargo run --release --bin omega-kernel -- benchmark-l2-gain --json
# Fast mechanism-only matrix preflight (not effectiveness evidence)
cargo run --release --bin omega-kernel -- benchmark-l2-gain --smoke --json

# Run a single external-telemetry closed-loop step with a preset.
cargo run --release --bin omega-kernel -- --preset control-plane step-external --step-id 1 --error 0.55 --risk 0.20 --json
# Dry-run an external step without saving state (--no-save).
omega-kernel --preset control-plane step-external --step-id 1 --error 0.55 --risk 0.20 --no-save --json
# Run the 7-combination closed-loop comparison benchmark.
omega-kernel benchmark-loops --scenario shift --steps 24 --json
# Start the optional operator dashboard.
cargo run --release --features gui --bin omega-dashboard
```

## Rust API

The default kernel persists state, audit events, and trajectory data under the state path. `Kernel::open(None)` resumes an existing state file when present or creates a new kernel otherwise.

```rust,no_run
use omega_cognitive_kernel::Kernel;

fn main() -> omega_cognitive_kernel::Result<()> {
    let mut kernel = Kernel::open(None)?;

    let report = kernel.run("maintain coherent self-model", 10)?;
    println!(
        "error {:.3} -> {:.3}; decreased={}",
        report.early_avg_err,
        report.final_avg_err,
        report.error_decreased
    );

    let replay = kernel.replay_trajectory(10)?;
    println!(
        "trajectory rows={}, accepted patches={}",
        replay.rows,
        replay.patches
    );

    kernel.save()?;
    Ok(())
}
```

Useful product-facing methods include:

| Method | Purpose |
|---|---|
| `step` / `run` | Execute one or multiple goal-driven cycles |
| `status` | Return operational metrics and safety state |
| `save` / `load` | Persist or restore the schema-versioned snapshot |
| `checkpoint` / `rollback` | Create or restore a full recovery snapshot |
| `audit_summary` / `audit_tail` | Inspect append-only audit events |
| `replay_trajectory` | Summarize trajectory JSONL without world re-execution |
| `set_trajectory_max_bytes` | Set the maximum size for new trajectory rows |
| `set_event_hook` | Receive events after durable audit append |
| `set_l2_enabled` | Enable or disable L2 interventions (default on) |
| `observe_l2_consequence` | Feed reward/error/risk feedback to L2 |
| `set_strategy_weight` | Apply an operator strategy-weight nudge |

For custom world integration, implement the public `Observer`, `DecisionMaker`, and `Executor` traits and construct the kernel with `Kernel::with_adapters` or `Kernel::with_adapters_and_path`. See [`docs/INTEGRATING.md`](docs/INTEGRATING.md) for adapter examples and feature flags, and [`docs/README.md`](docs/README.md) for the full documentation index.

## License

Dual-licensed under `MIT OR Apache-2.0` (`LICENSE-MIT`, `LICENSE-APACHE`). See [`NOTICE`](./NOTICE) for trademark and brand boundaries.
