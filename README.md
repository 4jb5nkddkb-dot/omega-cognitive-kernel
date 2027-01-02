# Omega Cognitive Kernel

**Bounded, auditable adaptive guardrails for AI agents, API gateways, and rate-limited services — in Rust, Python, and a single-binary MCP server.**

[![CI](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/actions/workflows/ci.yml/badge.svg)](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/omega-cognitive-kernel)](https://crates.io/crates/omega-cognitive-kernel)
[![docs.rs](https://docs.rs/omega-cognitive-kernel/badge.svg)](https://docs.rs/omega-cognitive-kernel/omega-cognitive-kernel/)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)

Omega sits in front of AI agents, APIs, and scripts and adapts runtime knobs
(`max_concurrency`, `retry_backoff_ms`, risk caps) online — behind a
deterministic, fail-closed state machine with hard parameter bounds, error
attribution, crash-safe persistence, and Prometheus observability. No model
retraining, no static limits, no ad-hoc `if 429` scripts.

> Omega is a research prototype for supervised pilots. Start in Shadow mode,
> validate on real traffic, and read [SECURITY_BOUNDARIES.md](SECURITY_BOUNDARIES.md)
> before unattended or safety-critical use.

## Table of Contents

- [Demo](#demo)
- [Quickstart](#quickstart)
- [Key features](#key-features)
- [Which API should I use?](#which-api-should-i-use)
- [How it works](#how-it-works)
- [Benchmarks and evidence](#benchmarks-and-evidence)
- [Installation](#installation)
- [Documentation](#documentation)
- [Safety and deployment notes](#safety-and-deployment-notes)
- [Contributing](#contributing)
- [Security reporting](#security-reporting)
- [License](#license)

## Demo

Reproducible dual-brain benchmark, recorded from the current release
(`cargo run --locked --release --features computer-use --example dual_brain_benchmark`):

![Omega Cognitive Kernel dual-brain benchmark demo](docs/assets/omega-v1000-demo.gif)

This is a deterministic **offline simulation** with modeled cost/latency
(10 tasks / 20 steps), not a measurement of real LLM traffic. Full assumptions
and limits: [docs/BENCHMARK_DUAL_BRAIN.md](docs/BENCHMARK_DUAL_BRAIN.md).

## Quickstart

### Python

```bash
python -m pip install omega-cognitive-kernel
```

```python
import omega_cognitive_kernel_python as ok

mgr = ok.ScopedAdaptiveGuard("./omega-scopes")
mgr.register(
    "openai",
    {"max_concurrency": 8.0, "retry_backoff_ms": 40.0},
    mode="shadow",  # safe start: proposals are recorded, not applied
    bounds={"max_concurrency": {"min": 1.0, "max": 12.0, "max_step_delta": 2.0}},
)
tracker = ok.AttributionTracker(min_sensor_confidence=0.5, healthy_error_threshold=0.35)

# A single noisy sample never tightens limits: the regime flips to
# `not_shan` only after `enter_not_shan_streak` (default 2) unhealthy samples.
tracker.observe(error=0.75, sensor_confidence=0.95)
snap = tracker.observe(error=0.75, sensor_confidence=0.95)
if snap["attribution"] == "model" and snap["regime"] == "not_shan":
    step = mgr.propose_and_apply("openai", {"max_concurrency": 4.0}, clamp=True)  # clamped to 6.0
    mgr.record_outcome("openai", step["proposal_id"], reward=0.75, error_delta=0.05)

print(mgr.to_prometheus_text())  # omega_adaptive_param{scope="openai", ...}
```

### Prebuilt binary (SHA-256 verification required)

```bash
curl -fsSL https://raw.githubusercontent.com/4jb5nkddkb-dot/omega-cognitive-kernel/main/scripts/install.sh | bash
```

The installer requires a matching SHA-256 checksum and stops before
extracting the archive if it is missing or mismatched (explicit opt-out:
`OMEGA_REQUIRE_SHA256=0`; a mismatch always fails).

### Rust

```bash
cargo add omega-cognitive-kernel
```

More walkthroughs: [3-minute dual-track guide](docs/THREE_MINUTE_QUICKSTART.md) ·
[MCP quickstart](docs/MCP_QUICKSTART.md) ·
[Prometheus + Grafana example](examples/observability/README.md) ·
[live HTTP 429 comparison](examples/python/http_rate_limit_guard.py).

## Key features

- **Hard safety bounds** — fail-closed `[min, max]` and `max_step_delta` clamping,
  safe `Shadow` default, monotonic rollback snapshots.
- **Error attribution & anti-flap** — separates Sensor / Model / Input faults;
  `Shan`/`NotShan` hysteresis so one noisy sample never triggers throttling.
- **Multi-route isolation** — govern independent upstream routes (`openai`,
  `github_api`, …) in one process or single-binary MCP server, with aggregated
  `scope="..."` Prometheus metrics and SQLite WAL persistence.
- **Training-free adaptation** — online changes are bounded `RuleEffect` data and
  validated `L2Policy` snapshots: inspectable, reversible, replayable.
- **Zero GPU, `no_std` + WASM + Python 3.10–3.15** — microsecond Rust core,
  thread-safe PyO3 bindings with PEP 561 stubs, full audit replay.

## Which API should I use?

| API surface | Best for | Safety default | Status |
| :--- | :--- | :--- | :--- |
| `AdaptiveGuard` / `ScopedAdaptiveGuard` + `AttributionTracker` (Rust / Python / MCP) | **Recommended starting point** for supervised pilots: single- or multi-route rate-limited APIs, gateways, agent tool loops | `keep` / `shadow` / `active` explicit | Adaptive Protocol v1 ([docs/ADAPTIVE_V1.md](docs/ADAPTIVE_V1.md)) |
| `DurableAdaptiveSession` / `AdaptiveSession` | Hosts needing idempotency keys, full-snapshot receipts, schema v7 persistence | `Keep` / `Shadow`; `Active` opt-in | Stable v1 contract |
| `ClosedLoopSession` | Preset-driven external telemetry loops | Preset-configured | `tests/closed_loop_matrix.rs` |
| `Kernel<O, D, E>` | Research / embedded `no_std` / WASM simulations | L1 off by default; L2 opt-out | L2 bandit: no reproducible gain shown ([docs/L2_BENCHMARK.md](docs/L2_BENCHMARK.md)) |

## How it works

```text
observe -> retrieve -> predict -> decide (under constraints)
        -> execute -> compute prediction error -> update memory
```

| Layer | Role | Default |
| :--- | :--- | :--- |
| **L0** world interaction | Observer / predictor / decision maker / executor loop (`L0WorldLayer`, custom adapters via `Kernel<O, D, E>`) | On |
| **L1** cognitive patches | Distills a candidate `CognitivePatch`; sanitized, sandbox-checked, versioned before install as `RuleEffect` | **Off** (static checks only; never executes patch code) |
| **L2** bounded meta-modulation | Queues validated `L2Policy` priors when regime/alignment/cooldown checks pass; rollback on bad consequences | On, bounded & reversible |

Details: [docs/CORE_CONCEPTS_ZH.md](docs/CORE_CONCEPTS_ZH.md)（中文）·
[ARCHITECTURE.md](ARCHITECTURE.md) · [docs/INTEGRATING.md](docs/INTEGRATING.md).

Seven closed-loop presets (`deterministic`, `hot-patcher`, `meta-guard`,
`fast-adapt`, `steady-prior`, `control-plane`, `full-kernel`) are selectable via
CLI `--preset` or Python `ClosedLoopSession`; compare them with
`omega-kernel benchmark-loops --scenario shift --steps 24 --json`.

## Benchmarks and evidence

- **Dual-brain routing demo** (modeled, offline): pure-slow $0.14500 / 20 slow
  calls vs dual-brain cold $0.02175 (−85%, 3 calls) and warm $0.00725 (−95%,
  1 call); pass 10/10, safety gates 2/2. Reproduce and read the limits in
  [docs/BENCHMARK_DUAL_BRAIN.md](docs/BENCHMARK_DUAL_BRAIN.md) — these numbers
  demonstrate routing mechanics, not production savings.
- **L2 bandit**: the preregistered experiment did **not** meet its reward
  criterion; see the honest negative result in [docs/L2_BENCHMARK.md](docs/L2_BENCHMARK.md)
  and "Known baseline gaps" in [ROADMAP.md](ROADMAP.md).

## Installation

```bash
# CLIs from a checkout (repository root)
cargo install --path . --locked                                   # omega-kernel
cargo install --path crates/omega-cli --locked                   # omega-agent
cargo install --path . --locked --features gui --bin omega-dashboard  # optional GUI (Rust 1.95+)
```

For reproducible source installs use `--git <repo-url> --rev <verified-full-commit>`.
Python bindings support CPython 3.10–3.15. Published artifacts and checksums:
[Releases](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/releases) ·
[crates.io](https://crates.io/crates/omega-cognitive-kernel).
CLI basics: `omega-kernel demo`, `run --steps 20`, `status [--json]`,
`audit --summary`, `replay --tail 15` — see [docs/quickstart.md](docs/quickstart.md).

## Documentation

- **Start here:** [docs/quickstart.md](docs/quickstart.md) · [docs/THREE_MINUTE_QUICKSTART.md](docs/THREE_MINUTE_QUICKSTART.md) · [docs/README.md](docs/README.md) (full index)
- **MCP:** [docs/MCP.md](docs/MCP.md) · [docs/MCP_PROXY.md](docs/MCP_PROXY.md) · [docs/MCP_VIEW.md](docs/MCP_VIEW.md)
- **Python:** [docs/PYTHON_GATEKEEPER.md](docs/PYTHON_GATEKEEPER.md) · [bindings/python/PYTHON_README.md](bindings/python/PYTHON_README.md)
- **Agent runtime:** [docs/AGENT_RUNTIME.md](docs/AGENT_RUNTIME.md) · [docs/ROADMAP_v6.0.md](docs/ROADMAP_v6.0.md) · [docs/CONTRACTS_v6.0.md](docs/CONTRACTS_v6.0.md)
- **Operations:** [docs/DASHBOARD.md](docs/DASHBOARD.md) · [examples/observability/README.md](examples/observability/README.md) · [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md)

## Safety and deployment notes

- Agent tests and synthesized code run in `strict` sandbox mode by default
  (Bubblewrap / Seatbelt / Docker; refuses to run unisolated). `--sandbox host`
  or `auto` warns on stderr.
- Pin a specific release (`OMEGA_VERSION=vX.Y.Z`), start in Shadow mode, and
  validate with real traffic before enabling active changes.
- Fleet HMAC authentication does not encrypt traffic — use TLS or a private
  network between hosts. See [SECURITY_BOUNDARIES.md](SECURITY_BOUNDARIES.md).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).
Prerequisites: Rust 1.89+ (1.95+ for the GUI), Python 3.10+.

## Security reporting

Please do not open a public issue for vulnerabilities — follow [SECURITY.md](SECURITY.md)
(or use GitHub private vulnerability reporting on this repository).

## License

Dual-licensed under `MIT OR Apache-2.0` ([LICENSE-MIT](LICENSE-MIT),
[LICENSE-APACHE](LICENSE-APACHE)). See [NOTICE](NOTICE) for trademark boundaries.
