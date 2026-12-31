# Omega Cognitive Kernel v8.0.0 — Autonomous Fleet & Federated Control Plane

## Summary

`v8.0.0` elevates Omega Cognitive Kernel from a single-repository governed agent into a **Multi-Repository Autonomous Fleet & Federated A2A `v0.2.5` Control Plane** across three production PRs (`#602`, `#603`, `#604`) — while preserving **zero new third-party dependencies**, `#![forbid(unsafe_code)]` across all four workspace crates, `0` non-test production `.rs` files `>= 1,000` LOC, `no_std`, WASM, Rust 1.89 MSRV (`msrv` & `bindings/python`), Rust 1.95 GUI MSRV (`std,gui`), zero plaintext secret persistence, and clean `cargo deny`.

## Highlights

### Phase 1 — Durable Multi-Repo Fleet Queue, Bounded Scheduler & `AgentRuntimeV8` (`#602`)
1. **Durable Multi-Repository Job Queue (`crates/omega-agent/src/fleet/store.rs`):**
   - `FleetJobStore` persists multi-repo `FleetJobRecord` queues via atomic write-rename (`0o600` on Unix) with hard DoS bounds (`MAX_FLEET_JOBS = 512`, `4 MiB`), strict ASCII `job_id` validation, canonical repository root resolution, fail-closed terminal cancellation, and crash-interrupted job recovery (`recover_interrupted_jobs` up to `max_retries`).
2. **Bounded Concurrent `FleetScheduler` (`crates/omega-agent/src/fleet/mod.rs`):**
   - Executes queued jobs concurrently across distinct repositories (`max_concurrency` clamped to `1..=8`, `std::thread::scope`) while enforcing **per-canonical-repo exclusive serialization** (zero overlapping file edits or Git index races).
   - Enforces a global **Fleet KillSwitch** (`with_kill_switch` / `trip_kill_switch` wired into `RepoFixRunHooks::cancel_flag`) and global **Fleet Token & Micro-USD Cost Budget Caps** (`max_fleet_tokens`, `max_fleet_cost_micros`) fail-closed across all workers.
3. **Dual CLI & Python SDK `AgentRuntimeV8`:**
   - Adds `omega-agent fleet <enqueue|list|status|cancel|recover|run-batch>` and converged `omega-kernel agent fleet <...>`.
   - Adds `AgentRuntimeV8` (`bindings/python/src/agent_v8.rs`) with full PEP 561 `.pyi` stubs and `pytest` coverage.
   - Updates Eval Markdown headings to version-agnostic `# Omega Evaluation Report` and `# Omega Benchmark Leaderboard`.

### Phase 2 — Federated A2A `v0.2.5` Multi-Agent Discovery, Governance Router & Failover (`#603`)
1. **Governance-Verified Federated A2A Router (`crates/omega-agent/src/federation/{mod,types,tests}.rs`):**
   - `FederatedGovernancePolicy` evaluates remote `GET /.well-known/agent.json` cards fail-closed before admitting any peer (verifying `forbidUnsafeCode`, `lifoRollback`, optional `multiRoleAudit` / `hardSandboxAvailable`, A2A protocol version, and optional `max_autonomy_level` ceiling). Non-compliant peers are marked `RejectedPolicy` and never receive work.
   - `FederatedPeerSpec` enforces `UPPER_SNAKE_CASE` env-var-only `bearer_token_env` (rejects raw tokens fail-closed), `https://` or loopback `http://`, blocks `@`/`?`/`#` URLs, and persists peer registries atomically (`0o600` on Unix) with zero plaintext secrets.
   - `FederatedAgentRegistry` (`MAX_FEDERATED_PEERS = 64`) routes `POST /a2a` `tasks/send` requests by skill & priority, cryptographically verifies every returned `A2aTask` via `verify_a2a_task_chain`, and automatically fails over on unreachable peers, tampered chains, or remote KillSwitch (`-32003`).
2. **Real Ephemeral Port Reporting (`crates/omega-agent/src/collab.rs`):**
   - `CollabServer::start` updates `bind_addr` to the actual bound `local_addr` so `/.well-known/agent.json` advertises the real port even on `127.0.0.1:0`.
3. **Dual CLI, Python & Live Dual-`CollabServer` Proof:**
   - Adds `omega-agent federation <add-peer|list|discover|dispatch>` and `omega-kernel agent federation <...>`.
   - Adds `AgentRuntimeV8.federation_*` methods + `.pyi` stubs and end-to-end live loopback dual-`CollabServer` integration proof (`crates/omega-agent/tests/v80_federated_a2a_fleet.rs`).

### Phase 3 — Unified Control Tower Console, Omega Studio `v8.0` Panel & Security Suite (`#604`)
1. **Unified Control Tower HTTP API & CSP-Hardened HTML Console (`crates/omega-agent/src/control_tower.rs`):**
   - Mounted behind `CollabServer`'s constant-time SHA-256 Bearer authentication and CSRF (`Sec-Fetch-Site` / `Origin`) defenses:
     - `GET /tower`: zero-JS dark-mode HTML console with strict `Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`, `X-Frame-Options: DENY`, `X-Content-Type-Options: nosniff`, `Cache-Control: no-store`, and strict `escape_html` XSS protection.
     - `GET /api/v8/tower/summary`, `GET /api/v8/fleet/jobs`, `POST /api/v8/fleet/enqueue`, `POST /api/v8/fleet/cancel`, `POST /api/v8/fleet/kill-switch` (atomic Hub + Fleet KillSwitch halt), and `GET/POST /api/v8/federation/peers`.
2. **Omega Studio `v8.0` Fleet & Federation Panel (`src/bin/omega_dashboard/studio/v8_fleet.rs`):**
   - Collapsible `v8.0 Fleet Queue & Federated Control Tower` panel inside `Agent Studio` for one-click goal enqueueing, queue refresh/cancel, global Fleet KillSwitch toggle, env-var-only peer registration, and non-blocking background peer discovery.
3. **Adversarial `v8.0` Security Regression Suite (`crates/omega-agent/tests/v80_security_regression.rs`):**
   - Verifies unauthenticated `401`, cross-site CSRF `403`, strict CSP + `X-Frame-Options: DENY` + HTML XSS escaping on `GET /tower`, path-traversal `job_id` rejection `400`, raw-secret / non-loopback HTTP peer rejection `400`, atomic Control Tower -> `FleetScheduler` KillSwitch halt, and autonomy ceiling rejection.

## Quick Try Commands

```bash
# 1. Enqueue & inspect a multi-repo Fleet job
omega-agent fleet enqueue --id fix-1 --repo ./my-repo --goal "Fix unit tests" --test-cmd "pytest -q" --priority high
omega-agent fleet status

# 2. Register & discover a federated A2A v0.2.5 peer (env-var token name only)
omega-agent federation add-peer --id peer-a --url https://agent-a.example.com --token-env OMEGA_PEER_A_TOKEN
omega-agent federation discover

# 3. Launch Omega Studio v8.0 desktop GUI (Fleet Queue + Federated A2A + Multi-Role Audit)
cargo run --release --features gui --bin omega-dashboard
```

## Verification

- `python3 scripts/check-release-version.py v8.0.0`
- `python3 scripts/test-dependency-audit-gate.py`, `test-python-release-workflow.py`, `test-workflow-security.py`, `test-install-script.py`
- `cargo fmt --all -- --check` & `rustfmt --edition 2021 --check bindings/python/src/*.rs`
- Non-test production `.rs` files `>= 1,000` LOC: **0**
- `cargo check --locked -p omega-cognitive-core --no-default-features` & `--lib --no-default-features`
- `cargo clippy --locked` (`--workspace --all-targets`, `omega-agent --features http-llm`, `--features std,gui --bin omega-dashboard`, `bindings/python`) `-D warnings`
- Cold `RUSTDOCFLAGS="-D rustdoc::broken-intra-doc-links" cargo doc --locked --workspace --no-deps`
- `cargo package --workspace --locked --no-verify --allow-dirty` (all 4 crates `8.0.0`)
- Full Rust tests (`omega-kernel`, `omega-cognitive-agent --features http-llm`, `omega-cognitive-cli`, `omega-dashboard`) & Python `pytest` (`test_agent_runtime_v6.py`, `test_agent_runtime_v7.py`, `test_agent_runtime_v8.py`)
