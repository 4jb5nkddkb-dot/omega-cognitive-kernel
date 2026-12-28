# Omega Cognitive Kernel v6.5.0

## Summary

`v6.5.0` delivers the **Real-World Dev Loop & Fail-Closed MCP Ecosystem** milestone across three phases (`#563`, `#564`, `#565`): safe Git branch isolation (`--branch <NAME|auto>`) and scoped-paths commits (`--commit-message`) with transactional rollback, real-time execution event streaming and fail-closed `KillSwitch` cancellation wired directly into `Agent Studio`, and a zero-new-dependency fail-closed **Model Context Protocol (MCP)** client, `AutonomyPolicy`/`ToolRegistry` bridge, and converged `mcp-discover` CLI subcommand — while preserving `no_std`, WASM, Rust 1.89 MSRV, `#![forbid(unsafe_code)]`, and clean `cargo deny`.

## Highlights

### 1. Phase 1 — Safe Git Branching, Scoped Commits & `repo_fix` Modularization (`#563`)
- **Transactional `CreateBranch` & Scoped `GitCommitLocal` (`crates/omega-agent/src/repo_fix/`):**
  - Added `RepoFixAction::CreateBranch { name }` (`ActionRiskTier::ReversibleWrite`) with strict `validate_safe_new_branch_name` validation and transactional rollback (switching back to the original branch/HEAD and deleting the newly created branch on failure).
  - Extended `RepoFixAction::GitCommitLocal { message, paths }` with explicit path scoping (`paths: Vec<String>`, defaulting to empty for backward compatibility) so automated fixes only stage and commit verified agent-modified files without sweeping unrelated working-tree changes.
  - Fixed a pre-existing silent `git reset --mixed -- <head>` rollback bug in `GitRepoHandler::rollback_checkpoint` to invoke `git reset --mixed <head>` with fail-closed error checking.
- **Unified `--branch` & `--commit-message` Options (`crates/omega-agent/src/runner/goal.rs`, `crates/omega-agent/src/bin/omega-agent.rs`, `src/cli/args.rs`):**
  - Added `--branch <NAME|auto>` (generating safe `omega/fix-<slug>` names when set to `auto`) and `--commit-message <MSG>` to `GoalFixOptions` and both `omega-agent fix-repo` and `omega-kernel agent fix-repo`.
- **Modularized `repo_fix` Hotspot:** Split `crates/omega-agent/src/repo_fix.rs` (1,254 lines) into `crates/omega-agent/src/repo_fix/{mod,git,fs_ops,tests}.rs`.

### 2. Phase 2 — Live Execution Event Streaming & KillSwitch Cancellation (`#564`)
- **Executor & Runner Live Hooks (`crates/omega-agent/src/executor/`, `crates/omega-agent/src/runner/`):**
  - Added `PlanExecutor::with_cancel_flag(Arc<AtomicBool>)` and `PlanExecutor::with_progress_callback(...)` alongside `RepoFixRunHooks` and `run_repo_fix_goal_with_hooks`.
  - Streams live progress events across repo scanning, LLM planning, patching, test verification, and replanning while checking the fail-closed cancel flag between steps to abort cleanly and trigger rollback.
- **`Agent Studio` Live Console & Git Workflow Controls (`src/bin/omega_dashboard/studio.rs`):**
  - Added a real-time **Live Execution Stream** console card showing timestamped stage/node updates as the background run progresses.
  - Added a red **`⏹ Cancel / KillSwitch`** button to stop in-flight runs immediately from the GUI.
  - Added graphical **Isolate on new branch (`omega/fix-*`)** and **Auto-commit verified modified files** toggles wired directly to `GoalFixOptions`.

### 3. Phase 3 — Zero-Dependency Fail-Closed MCP Client, Policy Bridge & `mcp-discover` (`#565`)
- **Fail-Closed MCP Client & Tool Bridge (`crates/omega-agent/src/mcp.rs`):**
  - Implemented `McpClient`, `McpToolPolicy` (defaulting every discovered MCP tool to `ActionRiskTier::Destructive` unless explicitly allowlisted or risk-mapped), and `McpToolBridge` integrating external MCP tools into `ToolRegistry` / `ToolInvoker` under full `AutonomyPolicy` + HITL governance.
  - **`StdioMcpTransport`:** Spawns local MCP servers with `Command::env_clear()` and explicit allowlisted environment variables only, using pure Rust `std` with zero external crates.
  - **`HttpMcpTransport` (`#[cfg(feature = "http-llm")]`):** Reuses workspace-locked `ureq` + `rustls` (zero new dependencies), supports both JSON-RPC and Streamable HTTP SSE (`text/event-stream`) responses, enforces HTTPS on non-loopback endpoints, and redacts Bearer tokens in `Debug` output.
- **Converged `mcp-discover` Subcommand (`crates/omega-agent/src/runner/mod.rs`, `crates/omega-agent/src/bin/omega-agent.rs`, `src/cli/`):**
  - Added `omega-agent mcp-discover` and `omega-kernel agent mcp-discover` (`discover_mcp_tools_json`) for both stdio (`--stdio <CMD> [--arg ...]`) and HTTP (`--url <URL> [--bearer-env <ENV>]`) MCP servers.
  - Fixed a bare-URL rustdoc warning in `src/cli/args.rs`.

## Verification

- `python3 scripts/check-release-version.py v6.5.0`
- `python3 scripts/test-dependency-audit-gate.py` & `cargo deny --manifest-path ./Cargo.toml --all-features --locked check -W unmaintained` & `cargo deny --manifest-path ./bindings/python/Cargo.toml --all-features --locked check -W unmaintained`
- `python3 scripts/test-python-release-workflow.py` & `python3 scripts/test-workflow-security.py` & `python3 scripts/test-install-script.py`
- `cargo fmt --all -- --check` & `rustfmt --edition 2021 --check src/bin/omega_dashboard/*.rs`
- `cargo check --locked -p omega-cognitive-core --no-default-features` & `cargo check --locked --lib --no-default-features`
- `cargo clippy --locked --workspace --all-targets -- -D warnings` & `cargo clippy --locked --no-default-features --features std,gui --bin omega-dashboard --tests -- -D warnings` & `cargo clippy --locked --all-targets --no-default-features --features msrv -- -D warnings`
- `RUSTDOCFLAGS="-D rustdoc::broken-intra-doc-links" cargo doc --locked --workspace --no-deps`
- `cargo package --workspace --locked --no-verify --allow-dirty`
- `cargo test --locked --no-default-features --features std,gui --bin omega-dashboard` (12/12), `cargo test --locked -p omega-cognitive-agent --features http-llm` (54/54), `cargo test --locked -p omega-cognitive-cli` (5/5), `cargo test --doc --locked --workspace` (8/8), and `python3 scripts/test-benchmark-repo-fix.py -v`
