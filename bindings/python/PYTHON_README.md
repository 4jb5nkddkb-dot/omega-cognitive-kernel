# Omega Cognitive Kernel — Python bindings

Python bindings for the training-free, auditable `RuleEffect` adaptation runtime. The package version is read dynamically from `bindings/python/Cargo.toml`, keeping it aligned with the Rust source.

**Status:** stable `v10.0.0` release (source version **10.0.0**). Includes the `v7.0` Bounded Autonomous Agent runtimes (`AgentRuntimeV6` and `AgentRuntimeV7` with repo-config discovery, controlled ReAct, verifiable eval benchmark, multi-role orchestration, headless CI auto-fix, and A2A `v0.2.5` Agent Card export, defaulting to `L2BoundedReversible` with fail-closed HITL destructive gates), `AdaptiveGuard` / `ScopedAdaptiveGuard`, `RuntimeController`, `DualBrainController`, and the simulated L0/L1/L2 `Kernel` (L1 self-modification disabled by default; bounded L2 modulation enabled).

## Install

```bash
python -m pip install omega-cognitive-kernel
```

The published distribution name is `omega-cognitive-kernel`; the import name is `omega_cognitive_kernel_python`.

## Type-checking support

The package follows PEP 561 and ships type information for the native extension: the wheel includes the `omega_cognitive_kernel_python.pyi` stub and the `py.typed` marker. Type checkers such as mypy and Pyright can use these declarations when your code imports `omega_cognitive_kernel_python`; no separate stub package is needed. The Python binding tests verify that both files are present in the built distribution.

## Quick start

### Recommended: `AdaptiveGuard` (zero-boilerplate guardrail)

Use `AdaptiveGuard` when integrating with rate-limited APIs, service gateways, or agent tool loops. It manages `request_id`/`proposal_id`/`execution_id` automatically and returns native Python `dict`s:

```python
import omega_cognitive_kernel_python as ok

# Start in safe Shadow mode (AdaptiveGuard.shadow) or opt into Active mode:
with ok.AdaptiveGuard.active({"max_concurrency": 4.0, "retry_backoff_ms": 40.0}) as guard:
    step = guard.propose_and_apply({"max_concurrency": 2.0, "retry_backoff_ms": 65.0})
    params = guard.params()  # applied snapshot (unchanged in shadow mode)
    guard.record_outcome(step["proposal_id"], reward=0.75, error_delta=0.05)
    recovery = guard.recommend_recovery()  # monotonic rollback advice to baseline
```

For an end-to-end live local HTTP `429` comparison (`Shadow` vs `Active`), see [examples/python/http_rate_limit_guard.py](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/blob/main/examples/python/http_rate_limit_guard.py).

| Class / Function | When to use |
| :--- | :--- |
| **`AgentRuntimeV6` / `v6_contract_manifest()`** | **`v6.0` Bounded Autonomous Agent bridge:** default `L2BoundedReversible` autonomy evaluation, HMAC-signed `AutonomyLease` attachment, `PlanGraph` validation, repo `WorldState` inspection, `NegativeConstraint` hybrid memory, and top-K semantic tool selection. |
| **`AdaptiveGuard`** | Default choice for external apps: thread-safe, auto-managed IDs, native `dict` returns, `keep`/`shadow`/`active` modes, optional `ParameterBound` clamping. |
| **`ScopedAdaptiveGuard`** | Multi-route / multi-upstream namespace manager isolating one `AdaptiveGuard` per scope with aggregated `scope="..."` Prometheus metrics. |
| **`AdaptiveSession`** | Low-level Adaptive Kernel Protocol v1 host integration with caller-controlled idempotency keys and JSON receipts. |
| **`ClosedLoopSession`** | Preset-driven external telemetry loop with `PolicySchema` bounds and checkpoint rollback. |
| **`Kernel`** | Full simulated L0/L1/L2 kernel loop, checkpoints, trajectory replay, and Prometheus metrics. |
| **`RuntimeController`** | Autonomous Agent Runtime control plane (`v3.0.0+`): inject daemon trigger events, inspect runtime/memory/trace status, and manage HITL approval tickets. |
| **`DualBrainController`** | Dual-brain Fast/Slow escalation and Alaya macro distillation controller (`v4.0.0+`). |

### `AgentRuntimeV6` & `AgentRuntimeV7` Quick start (`v10.0.0` Bounded Autonomous Agent)

```python
import omega_cognitive_kernel_python as ok

manifest = ok.v6_contract_manifest()
print(manifest["series"], manifest["default_autonomy_level"])  # v6 l2_bounded_reversible

rt = ok.AgentRuntimeV6(state_dir=".omega-v6")
# Reversible checkpointed write executes autonomously at L2:
print(rt.evaluate_autonomy("reversible_write", "repo/src/lib.rs", has_checkpoint=True))
# Destructive actions always fail closed behind HITL approval:
print(rt.evaluate_autonomy("destructive", "git-push:origin/HEAD", has_checkpoint=True))
# Inspect git/workspace WorldState (releases GIL):
world = rt.inspect_repo_world(".")

# Execute a repo bug-fix PlanGraph with optional Python planner/verifier callbacks:
plan_json = rt.build_repo_bugfix_plan(
    "fix-1", "Fix off-by-one bug", "calc.py", "return x + 2", "return x + 1",
    ["python3", "-B", "-m", "unittest", "test_calc.py"],
)
report = rt.run_repo_fix_plan(".", plan_json)
print(rt.render_top_view(repo_root="."))  # pauses at destructive `git_push`
# Approve or deny the paused HITL node:
# rt.resume_hitl(".", "git_push")  # or rt.deny_hitl("git_push", reason="hold release")
```

### `RuntimeController` Quick start (`v3.0.0+` Agent Runtime)

```python
import omega_cognitive_kernel_python as ok

ctrl = ok.RuntimeController(".omega-runtime")
event = ctrl.inject_event("alerts.disk", {"usage_pct": 92}, source="monitor")
status = ctrl.status()  # daemon heartbeat, task queue, approvals, memory, traces

for ticket in ctrl.list_approvals(status="pending"):
    ctrl.approve(ticket["ticket_id"], actor="oncall", note="verified safe")
```

### `Kernel` Quick start

```python
import omega_cognitive_kernel_python as ok

kernel = ok.Kernel.with_state_path("./agent-state.json")
report = kernel.run("maintain coherent self-model", 10)
print(
    f"error {report.early_avg_err:.3f} -> {report.final_avg_err:.3f}; "
    f"decreased={report.error_decreased}"
)

checkpoint = kernel.create_checkpoint("before-review")
kernel.run("try another policy", 3)
kernel.rollback(checkpoint.id)
kernel.save()
```

`Kernel.open(path)` loads an existing state file or creates a new kernel at that path. `Kernel.in_memory()` instead stores kernel snapshots in an in-process `MemoryStateStore`; audit logs and explicit checkpoint files still use their existing file-backed paths. Always use a dedicated state directory with file-backed kernels.

`Kernel` can also be used as a synchronous context manager. Leaving the `with` block saves state through the configured store, including when the block raises; the original exception is not suppressed. If the final save fails, the save error is raised and Python chains any block exception as its context. This is a persistence boundary, not a resource-close or rollback boundary: the kernel remains usable after the block, and repeated `with` blocks save again.

```python
import omega_cognitive_kernel_python as ok

with ok.Kernel.with_state_path("./agent-state.json") as kernel:
    kernel.run("maintain coherent self-model", 10)
    metrics = kernel.metrics_snapshot()
    print(metrics.steps_total, metrics.average_prediction_error)
```

### `AdaptiveSession` Quick start (Adaptive Kernel Protocol v1)

```python
import json
import omega_cognitive_kernel_python as ok

baseline = {"temperature": 0.25, "max_concurrency": 4.0}
with ok.AdaptiveSession.open_active(baseline, state_path="./adaptive-state.json") as session:
    resp = json.loads(
        session.propose("req-1", "prop-1", "digest-1", "active", {"temperature": 0.20, "max_concurrency": 3.0})
    )
    if resp["decision"] == "active_proposal":
        confirmed = json.loads(
            session.acknowledge_applied("prop-1", "exec-1", resp["candidate_snapshot"]["params"])
        )
        session.feedback_completed("fb-1", "prop-1", "exec-1", 0.5, -0.05, 0.0)
        recovery = json.loads(session.recommend_recovery(baseline))
        print(confirmed["version"], recovery["next_candidate_version"])
```

Use `AdaptiveSession.open_keep(...)` (default non-mutating) or `AdaptiveSession.open_shadow(...)` (non-executable trial snapshots) before opting into `open_active(...)`. See `examples/python/adaptive_v1_host.py` for a full reference host.

### `ClosedLoopSession` Quick start

```python
import json
import omega_cognitive_kernel_python as ok

with ok.ClosedLoopSession.from_preset("control_plane", "/tmp/omega.json") as session:
    directive = json.loads(session.step_external_json(1, 0.55, 0.20))
```

`ClosedLoopSession` can be used as a synchronous context manager. Leaving the `with` block saves the current kernel state, including when the block raises. If saving succeeds, the block's exception is propagated rather than suppressed. If the final save fails, that save exception is raised; when the block also raised, Python chains the block exception as the save exception's `__context__`. This is a persistence boundary, not a transaction or rollback boundary.

`ClosedLoopSession` supports cross-process persistence of `ExternalLoopState` (`step_id` idempotency, cooldown backoff, and checkpoints) via the `Kernel` state file, automatically writes to `AuditLog`, and exposes real `L2MetaLayer` metrics (`kl_prior_bias`, `lyapunov_potential`, `lyapunov_veto`, `alpha`, `beta`, `selected_expert`) in the `l2_prior` payload returned by `step_external_json` / `step_internal_json`. When `autosave` and `auto_checkpoint_on_patch` are enabled, `step_external_json` automatically persists a real `CheckpointStore` snapshot when an active patch is triggered, exposing `checkpoint_uuid` and `rollback_checkpoint_uuid` (on degradation rollback) in the returned JSON (interoperable with `CheckpointStore.beside_state(...).list()` and CLI `checkpoints` / `rollback`).


You can also pass the optional `policy_schema_json` parameter to `ClosedLoopSession.from_preset(..., policy_schema_json=...)` with a `PolicySchema` JSON declaring each parameter's `min`, `max`, `initial`, `max_step`, and `direction` (`decrease_on_error` / `increase_on_error`). The kernel automatically returns the strictly clamped parameter table in `active_params` and restores it on degradation rollback and across process restarts.
**Preset selection tip (7 modes):** For external LLM agents and microservices, prefer `control_plane` (`(0, 1, 1)`); use `meta_guard` (`(0, 0, 1)`) for read-only macro supervision, and `hot_patcher` (`(0, 1, 0)`) for lightweight hot-patching without meta-layer overhead. Internal-loop presets include `deterministic` (`(1, 0, 0)`), `fast_adapt` (`(1, 1, 0)`), `steady_prior` (`(1, 0, 1)`, production default), and `full_kernel` (`(1, 1, 1)`). See `examples/python/llm_agent_guard.py` and `examples/python/service_policy_adapter.py` in the repository for runnable examples.

## Exposed API

- `Kernel`: `new`, `with_state_path`, `in_memory`, `open`, `from_config_path`, `step`, `run`, `status`, `metrics_snapshot`, `save`, `snapshot_json`, `apply_snapshot_json`, and synchronous context-manager support.
- Safety and policy controls: `create_checkpoint`, `list_checkpoints`, `rollback`, `set_strategy_weight`, `set_l2_enabled`, `set_audit_max_bytes`, `audit_max_bytes`, `redact_user_content`, `set_redact_user_content`, and `has_custom_state_store`.
- Runtime settings: `autosave`, `auto_checkpoint_on_patch`, and `dump_trajectory` getters/setters; `trajectory_max_bytes()` / `set_trajectory_max_bytes()` control the default 64 MiB trajectory limit.
- Observability: `KernelMetricsSnapshot` is a read-only snapshot of current counts, scalar gauges, and L2 gate state; `replay_trajectory`, `AuditLog.beside_state`, `read_all`, `tail`, `poll_after`, and `summarize`.
- `CheckpointStore`: read persisted checkpoint metadata and snapshots.
- `ClosedLoopSession`: closed-loop control session supporting all 7 `(L0, L1, L2)` presets (`deterministic`, `hot_patcher`, `meta_guard`, `fast_adapt`, `steady_prior`, `control_plane`, `full_kernel`), with `from_preset`, `switches_json`, `step_internal_json`, and `step_external_json`.
- `AgentRuntimeV6` & `v6_contract_manifest()`: `v6` Bounded Autonomous Agent bridge (`autonomy_level`, `attach_lease`, `evaluate_autonomy`, `trip_kill_switch`, `validate_plan_json`, `build_repo_bugfix_plan`, `run_repo_fix_plan` with `max_tokens`/`max_cost_micros`/`sandbox_mode`/`sandbox_image`, `resume_hitl`, `deny_hitl`, `render_top_view`, `inspect_repo_world`, `record_negative_constraint`, `matching_constraints`, `consolidate_memory`, `select_top_k_tools`, `audit_synthesized_source`, `init_git_repository`, `collect_follow_up_context`, `build_pr_summary_markdown`, `discover_mcp_stdio_tools`, `probe_available_sandboxes`).
- `RuntimeController` & `DualBrainController`: daemon/approval control plane (`inject_event`, `status`, `list_approvals`, `approve`) and dual-brain Fast/Slow + Alaya macro controller.
- `AttributionTracker`: Rust-core-backed thread-safe error attribution classifier (`none`/`sensor`/`model`/`input`) and `shan`/`not_shan` hysteresis streak tracker.
- `AdaptiveGuard` & `ScopedAdaptiveGuard`: Rust-core-backed thread-safe guardrails for single-route and multi-route adaptive control (`keep`/`shadow`/`active`, `set_bounds`, `clamp_params`, `propose_and_apply`, `record_outcome`, `record_unknown`, `recommend_recovery`, `stats`/`all_stats`, and `to_prometheus_text`).

The Python wrapper currently exposes the built-in simulated observer/executor, not custom Python observer or executor callbacks.

## Build and test from source

Run from the repository root:

```bash
python -m venv .venv
. .venv/bin/activate
python -m pip install 'maturin>=1.4,<2' pytest
maturin develop --manifest-path bindings/python/Cargo.toml --release
python -m pytest
```

To produce a wheel without installing it:

```bash
maturin build --manifest-path bindings/python/Cargo.toml --release --out /tmp/omega-wheelhouse
python -m pip install --force-reinstall /tmp/omega-wheelhouse/omega_cognitive_kernel-*.whl
python -m pytest
```

Do not use the wheel checked into older development branches as a test dependency; it is version- and interpreter-specific.

## Safety and limitations

- `self_modify_enabled` defaults to `false`.
- Audit JSONL appends default to a 64 MiB file ceiling. Use `kernel.set_audit_max_bytes(bytes)` before running steps to choose a different ceiling; exceeding it fails closed without truncating earlier records.
- Policy updates are bounded structured `RuleEffect` values, not arbitrary code execution.
- Use checkpoints, rollback, audit logs, and replay to inspect behavior.
- CPython 3.10–3.15 are officially supported and covered by CI and the release wheel workflow. The package minimum remains Python 3.10.
- For custom real-world adapters and async I/O, use the Rust API described in the [integration guide](../../docs/INTEGRATING.md).

## License

Dual-licensed under `MIT OR Apache-2.0` for source code; see the repository `LICENSE-MIT`, `LICENSE-APACHE`, and `NOTICE` for license and trademark terms.

## 3-Line Gatekeeper Quickstart

See [`examples/python/gatekeeper_3lines.py`](../../examples/python/gatekeeper_3lines.py) and [`docs/PYTHON_GATEKEEPER.md`](../../docs/PYTHON_GATEKEEPER.md) for guarding any Python function or API budget in 3 lines.
