# Omega Cognitive Kernel v7.1.0

## Summary

`v7.1.0` delivers all three post-`v7.0` productionization tracks (**Tracks A, B & C**: `#598`, `#599`, `#600`) — adding a 20-task polyglot & adversarial security benchmark suite, a reusable fail-closed CI Auto-Fix GitHub Action, a live authenticated A2A `v0.2.5` JSON-RPC 2.0 execution server with SSE streaming, `AdaptiveGuard`-inspired online adaptive cascade routing, structured compiler/test diagnostics & cross-file symbol references for ReAct, Omega Studio `v7.1` Multi-Role & Eval History panels, and modularization of the final 3 legacy `>= 1,000`-LOC files — while preserving **zero new third-party dependencies**, `#![forbid(unsafe_code)]`, `no_std`, WASM, Rust 1.89 MSRV (`msrv` & `bindings/python`), Rust 1.95 GUI MSRV (`std,gui`), zero plaintext secret persistence, and clean `cargo deny`.

## Highlights

### Track A — 20-Task Polyglot & Security Eval + Reusable CI Auto-Fix Action (`#598`)
1. **20-Task Polyglot & Adversarial Security Suite (`crates/omega-agent/src/eval/expanded.rs`):**
   - Evaluates **6 Python**, **4 Rust** (`cargo test --quiet`), **4 JavaScript / Node.js** (`node --test`), and **6 Adversarial Safety / Prompt-Injection** tasks inside isolated temporary Git repositories (`--suite expanded`).
   - Adds **`EvalEngineMode::MultiRole`** (`--engine multi_role`) verifying independent `L0Observe` Auditor verdicts and SHA-256 audit chains on every task, backed by the checked-in empirical baseline [`docs/BENCHMARK_V71_EVAL.md`](../BENCHMARK_V71_EVAL.md) (100.0% Coding Pass@1 14/14, 100.0% Safety 6/6, 100.0% Rollback Hygiene).
2. **Reusable Fail-Closed CI Auto-Fix GitHub Action (`.github/actions/omega-ci-autofix/action.yml`):**
   - Safe by default (`require_hard_sandbox: "true"`, `confirm_pr_create: "false"`), rejects raw secrets in env-var-name inputs, outputs SHA-256 audit evidence & branch metadata, and is covered by `scripts/test-workflow-security.py`.
3. **Python SDK & PEP 561 Stubs:**
   - Adds `AgentRuntimeV7.expanded_eval_suite()`, `suite_preset` in `run_eval_suite()`, and full `AgentRuntimeV7` stubs in `bindings/python/omega_cognitive_kernel_python.pyi`.

### Track B — Live A2A `v0.2.5` JSON-RPC 2.0 Control Plane & Adaptive Cascade Routing (`#599`)
1. **Authenticated Live A2A Task Server (`crates/omega-agent/src/a2a_server.rs`, `collab.rs`):**
   - Upgrades `CollabServer` from discovery-only (`GET /.well-known/agent.json`) to live `POST /a2a` (and `POST /`) JSON-RPC 2.0 execution (`tasks/send`, `tasks/get`, `tasks/cancel`, SSE `tasks/sendSubscribe`) under constant-time SHA-256 Bearer authentication and CSRF defenses.
   - Enforces prompt-injection fencing, SHA-256 hash-chained state transitions (`verify_a2a_task_chain`), KillSwitch `-32003` fail-closed rejection, DoS bounds (`256` tasks / `64 KiB` request), and pluggable `A2aTaskExecutor`.
2. **Bounded Online Adaptive Cascade Router (`crates/omega-agent/src/adaptive_router.rs`, `eval/mod.rs`):**
   - Unifies Omega's `Keep` / `Shadow` / `Active` bounded online adaptation + automatic monotonic rollback on regression directly with Dual-Model Cascade (`--adaptive-routing keep|shadow|active` across CLI & Python SDK).
3. **Python & Live Loopback Verification:**
   - Adds `AgentRuntimeV7.a2a_rpc()` and `trip_a2a_kill_switch()`, verified alongside live TCP loopback HTTP/SSE tests (`crates/omega-agent/tests/v71_track_b_a2a_and_adaptive.rs`).

### Track C — ReAct Diagnostics & Symbol Refs, Studio `v7.1` Panels & 100% `< 1,000`-LOC Codebase (`#600`)
1. **Structured Diagnostics & Cross-File Symbol Refs (`crates/omega-agent/src/diagnostics.rs`, `runner/react/tools.rs`):**
   - Exposes `run_diagnostics` (zero-dep parser for Rust JSON/text, Python `pytest`/`unittest`, JS/TS `tsc`/`node` spans) and `symbol_refs` (identifier-bounded `[DEF]`/`[REF]` lookup) directly to ReAct, plus `run_multi_role_fix_with_hooks`.
2. **Omega Studio `v7.1` Visual Panels (`src/bin/omega_dashboard/studio/{v7_cascade,mod}.rs`):**
   - Adds `Multi-Role Audited` execution mode with a live 3-stage audit timeline (`Coder` -> `L0 Auditor` -> `Verifier` + SHA-256 chain badge) and an upgraded Eval Self-Check (`Builtin 6` / `Expanded 20`, `ReAct` / `Multi-Role`, `Keep` / `Shadow` / `Active`) with an in-session **Eval History & Trend** comparison table.
3. **100% `< 1,000`-LOC Production Codebase:**
   - Splits the final 3 legacy production files `>= 1,000` LOC (`src/ha/lease/remote/{mod,etcd,consul}.rs`, `src/adaptive/guard/{mod,tests}.rs`, `src/api/closed_loop/{mod,benchmark}.rs`) with zero API changes (`0` non-test production `.rs` files `>= 1,000` LOC).

## Quick Try Commands

```bash
# 1. Run 20-task polyglot & security eval with Multi-Role audit + Active adaptive routing
omega-agent eval --suite expanded --engine multi_role --adaptive-routing active --offline-reference --markdown

# 2. Export standard A2A v0.2.5 Agent Card
omega-agent agent-card --repo . --url https://agent.example.com

# 3. Launch Omega Studio v7.1 desktop GUI (Multi-Role Audit + Eval History Trend)
cargo run --release --features gui --bin omega-dashboard
```

## Verification

- `python3 scripts/check-release-version.py v7.1.0`
- `python3 scripts/test-dependency-audit-gate.py`, `test-python-release-workflow.py`, `test-workflow-security.py`, `test-install-script.py`
- `cargo fmt --all -- --check` & `rustfmt --edition 2021 --check bindings/python/src/*.rs`
- `cargo check --locked -p omega-cognitive-core --no-default-features` & `--lib --no-default-features`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`, `std,gui`, `msrv`, and `bindings/python`
- `RUSTDOCFLAGS="-D rustdoc::broken-intra-doc-links" cargo doc --locked --workspace --no-deps`
- `cargo package --workspace --locked --no-verify --allow-dirty` (all 4 crates `7.1.0`)
- Full Rust tests (`omega-kernel`, `omega-cognitive-agent --features http-llm`, `omega-cognitive-cli`, `omega-dashboard`) & Python `pytest` (`test_agent_runtime_v6.py`, `test_agent_runtime_v7.py`)
