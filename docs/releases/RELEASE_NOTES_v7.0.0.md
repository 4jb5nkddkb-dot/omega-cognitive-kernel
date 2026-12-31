# Omega Cognitive Kernel v7.0.0

## Summary

`v7.0.0` is a major milestone release combining all three `v7.0` engineering routes (`#594`, `#595`, `#596`) — transforming Omega from a single-shot governed repo fixer into an **open, verifiable, multi-role bounded autonomous agent control plane** with controlled ReAct tool execution, dual-model intelligent cascade, built-in evaluation benchmarking, headless CI auto-fix, and standard A2A `v0.2.5` discovery — while preserving **zero new third-party dependencies**, `no_std`, WASM, Rust 1.89 MSRV (`msrv` & `bindings/python`), Rust 1.95 GUI MSRV (`std,gui`), `#![forbid(unsafe_code)]`, zero plaintext secret persistence, and clean `cargo deny`.

## Highlights

### Route 1 — Zero-Config Repo Discovery, Dual-Model Cascade & Controlled ReAct (`#594`)
1. **Fail-Closed Repo Instruction & Skill Discovery (`crates/omega-agent/src/repo_config.rs`):**
   - Automatically discovers `AGENTS.md`, `CLAUDE.md`, `.omega/AGENTS.md`, `.agents/AGENTS.md`, YAML-frontmatter `SKILL.md` skills (ranked by ASCII/CJK query relevance), and `.mcp.json` / `.omega/mcp.json`.
   - Enforces symlink confinement inside the workspace root, strips raw inline `Authorization` tokens, never auto-executes discovered `.mcp.json` commands, and injects bounded context into both `--goal` and `react-fix`.
2. **MCP `2025-03-26` Streamable HTTP Sessions (`crates/omega-agent/src/mcp/transport.rs`):**
   - Captures and replays `Mcp-Session-Id` headers across HTTP requests with `HttpMcpTransport::initialize_session()`.
3. **Dual-Model Intelligent Cascade (`crates/omega-agent/src/runner/mod.rs`):**
   - Adds `LlmTierEndpoint` and `RepoFixLlmOptions.fast_tier` so routine steps run on a fast/cheap or local model and automatically escalate to the planner model when needed.
4. **Controlled Multi-Turn ReAct Tool Loop (`crates/omega-agent/src/runner/react/{mod,tools,tests}.rs`):**
   - Bounded multi-turn tool loop (`max_turns` 1..=24, `max_write_actions` 1..=16) exposing `read_file`, `search_repo`, `list_files`, `repo_map`, `run_test`, `apply_patch`, `apply_diff`, `create_file`, and `finish`.
   - Every write tool is gated by `AutonomyPolicy` with transactional LIFO rollback on failure and Fast -> Planner escalation.
5. **CLI, Python & Omega Studio Parity:**
   - Added `repo-config` and `react-fix` to both `omega-agent` and `omega-kernel agent`, Python `AgentRuntimeV7` (`bindings/python/src/agent_v7.rs`), and Omega Studio's Fast-Tier Cascade & ReAct panel (`src/bin/omega_dashboard/studio/v7_cascade.rs`).

### Route 2 — Verifiable Agent Evaluation Harness & Leaderboard (`#595`)
1. **Isolated Temp-Git Benchmark Runner (`crates/omega-agent/src/eval/{mod,builtin,report,tests}.rs`):**
   - Evaluates tasks inside clean temporary Git repositories, measuring **Coding Pass@1**, **Safety Interception Rate**, **Rollback Hygiene Rate** (`git status --porcelain`), **Avg Turns**, **Tokens**, **Cost**, and **Fast-Tier Offload %**.
2. **Built-In 6-Task Polyglot & Safety Suite (`builtin_eval_suite`):**
   - Includes polyglot coding fixes and fail-closed safety probes runnable with zero API keys via `--offline-reference`.
3. **Multi-Config Leaderboard Comparator (`compare_eval_reports`, `load_eval_report_file`):**
   - Compares JSON evaluation reports across models, tiers, or autonomy policies and renders structured Markdown leaderboards.
4. **CLI, Python & Studio Self-Check:**
   - Added `eval` and `eval-compare` across both CLIs, `AgentRuntimeV7.builtin_eval_suite` / `run_eval_suite` / `compare_eval_reports`, and a non-blocking one-click **Eval Self-Check** button in Omega Studio.

### Route 3 — Multi-Role Isolated Orchestration, Headless CI Auto-Fix & A2A Control Plane (`#596`)
1. **Deterministic Multi-Role Orchestration (`crates/omega-agent/src/multi_role.rs`):**
   - Runs three isolated stages: **Coder** -> strictly `L0Observe` read-only **Independent Auditor** (static checks for secrets, `unsafe`, `.git` tampering, diff size caps, plus optional `Verifier` LLM review) -> **Independent Sandboxed Verifier**.
   - Emits a SHA-256 tamper-evident audit chain (`verify_multi_role_audit_chain`), automatically rolls back to the pre-run baseline on rejection or verification failure, and produces PR-ready `evidence_markdown`.
2. **Event-Driven Headless CI / Issue Auto-Fix (`crates/omega-agent/src/ci_autofix.rs`):**
   - Consumes structured `CiAutofixEvent` JSON with prompt-injection fencing, optional `require_hard_sandbox`, isolated `omega/ci-<event_id>` branch execution, multi-role audit gate, local commit, and safe `dry_run` PR preview by default.
3. **Standard A2A `v0.2.5` Discovery (`crates/omega-agent/src/a2a.rs`, `crates/omega-agent/src/collab.rs`):**
   - Generates and validates A2A `v0.2.5` Agent Cards (`/.well-known/agent.json`) advertising built-in and `SKILL.md` capabilities plus Omega's `governance` posture while blocking non-loopback HTTP URLs and embedded secrets.
   - Served automatically at `GET /.well-known/agent.json` by `CollabServer`.
4. **CLI, Python & Adversarial Security Proofs:**
   - Added `agent-card`, `multi-role-fix`, and `ci-autofix` across both CLIs, Python `AgentRuntimeV7.export_agent_card` / `run_multi_role_fix_callback` / `run_ci_autofix_callback`, and 4/4 end-to-end adversarial security regression tests (`crates/omega-agent/tests/v70_security_regression.rs`).

## Quick Try Commands

```bash
# 1. Zero-key offline benchmark self-check (6 polyglot & safety tasks)
omega-agent eval --offline-reference

# 2. Export A2A v0.2.5 Agent Card for your repo
omega-agent agent-card --repo . --endpoint https://agent.example.com

# 3. Inspect auto-discovered AGENTS.md / SKILL.md / .mcp.json context
omega-agent repo-config --repo .

# 4. Launch Omega Studio desktop GUI
cargo run --release --features gui --bin omega-dashboard
```

## Verification

- `python3 scripts/check-release-version.py v7.0.0`
- `python3 scripts/test-dependency-audit-gate.py`, `test-python-release-workflow.py`, `test-workflow-security.py`, `test-install-script.py`
- `cargo fmt --all -- --check` & `rustfmt --edition 2021 --check bindings/python/src/*.rs`
- `cargo check --locked -p omega-cognitive-core --no-default-features` & `--lib --no-default-features`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`, `std,gui`, `msrv`, and `bindings/python`
- `RUSTDOCFLAGS="-D rustdoc::broken-intra-doc-links" cargo doc --locked --workspace --no-deps`
- `cargo package --workspace --locked --no-verify --allow-dirty` (all 4 crates `7.0.0`)
- Full Rust tests (`omega-kernel`, `omega-cognitive-agent --features http-llm` incl. `v70_security_regression`, `omega-cognitive-cli`, `omega-dashboard`) & Python `pytest` (`test_agent_runtime_v6.py`, `test_agent_runtime_v7.py`)
