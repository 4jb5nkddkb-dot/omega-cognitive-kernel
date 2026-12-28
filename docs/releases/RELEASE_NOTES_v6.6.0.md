# Omega Cognitive Kernel v6.6.0

## Summary

`v6.6.0` delivers the **MCP Studio, Interactive Dev Loop & 4-Channel Parity** milestone (`#567`, `#568`, `#569`, `#577`): desktop OS clipboard copy/paste + pure-Rust cross-platform OS Keyring secret storage in `omega-dashboard`, fail-closed external MCP read-only context gathering across `--goal`, CLI, GUI, and Python SDK, multi-turn same-branch Follow-Up refinements with cumulative token/micro-USD cost budgets, Markdown PR summary export, one-click non-Git repository initialization, validated monorepo subdirectory scoping, GUI hotspot modularization, and a dedicated adversarial security regression suite — while preserving `no_std`, WASM, Rust 1.89 MSRV (`msrv` & `bindings/python`), `#![forbid(unsafe_code)]`, zero plaintext secret persistence, and clean `cargo deny`.

## Highlights

### 1. Desktop Clipboard & Cross-Platform OS Keyring Vault (`#567`)
- **Native Clipboard Copy/Paste (`Cargo.toml`):** Enabled `eframe/clipboard` under the optional `gui` feature so every text field in `omega-dashboard` supports native OS copy/paste (`Ctrl+C`/`Ctrl+V`, `Cmd+C`/`Cmd+V`).
- **Masked Session Key & Pure-Rust OS Keyring (`src/bin/omega_dashboard/keyring_store.rs`):** Added masked in-memory Session API Key input and optional OS Keyring persistence (`keyring-core` + Linux Secret Service via `zbus-secret-service-keyring-store` with pure-Rust `crypto-rust`, macOS Keychain via `apple-native-keyring-store`, Windows Credential Manager via `windows-native-keyring-store`), strictly isolating secrets by provider/slot and never writing credentials to preferences JSON or logs.

### 2. Phase 1 — Fail-Closed MCP in `--goal`, CLI & `Agent Studio` (`#568`)
- **Bounded Read-Only MCP Context Gathering (`crates/omega-agent/src/runner/goal.rs`, `crates/omega-agent/src/runner/mod.rs`):** Added `McpServerAttachment`, `McpDiscoveryReport`, `build_mcp_bridge`, `discover_mcp_tools`, and bounded read-only `collect_mcp_context` (wrapping external outputs inside `UNTRUSTED EXTERNAL MCP CONTEXT` delimiters, capping per-tool/total UTF-8 bytes, and emitting `mcp:tool_blocked` progress events whenever the LLM attempts denied, unknown, or non-read-only tools).
- **Converged CLI & `Agent Studio` MCP Panel (`crates/omega-cli/src/main.rs`, `src/cli/`, `src/bin/omega_dashboard/mcp_panel.rs`):** Added `--mcp-*` flags to `fix-repo` across `omega-agent` and `omega-kernel agent`, built a dedicated `Agent Studio` MCP server card with async tool discovery and OS Keyring HTTP Bearer token storage (`mcp:<server>:<env_slot>`), and boxed large clap subcommand structs (`FixRepoArgs`, `McpServeArgs`, `McpProxyArgs`, `McpAuditArgs`, `McpViewArgs`) to keep debug test stack frames compact.

### 3. Phase 2 — Follow-Up Loop, Budgets, PR Summary, `git init` & Monorepo Scoping (`#569`)
- **Fail-Closed Cumulative Token & Cost Budgets (`crates/omega-agent/src/reasoning.rs`, `crates/omega-agent/src/runner/`):** Added `ReasoningRouter::with_max_total_tokens`, `ReasoningRouter::with_max_total_cost_micros`, and pre/post-call `check_budget` synced with `AutonomyPolicy::max_cost_micros` so runs halt immediately once budgets are exhausted.
- **Same-Branch Multi-Turn Follow-Up & PR Summary (`crates/omega-agent/src/runner/mod.rs`, `src/bin/omega_dashboard/studio/`):** Added `collect_follow_up_context` (`--follow-up` CLI flag & GUI `↪ Run Follow-Up`), `build_pr_summary_markdown` (`--pr-summary-out` CLI flag & GUI `📋 Copy PR Summary Markdown`), one-click `init_git_repository` (`⚙ Init Git Repo` for non-Git folders), and path-validated monorepo `repo_subdir` scoping (`--repo-subdir` & GUI input).

### 4. Phase 3 — Python SDK Parity, GUI Modularization & Adversarial Security Suite (`#577`)
- **Python SDK 4-Channel Parity (`bindings/python/`):** Exposed `init_git_repository`, `collect_follow_up_context`, `build_pr_summary_markdown`, `discover_mcp_stdio_tools` (pure `std`, zero HTTP/TLS crate bloat, Rust 1.89 MSRV), and `max_tokens`/`max_cost_micros` on `run_repo_fix_plan` & `resume_hitl`, with updated PEP 561 `.pyi` stubs and pytest coverage (`7/7`).
- **GUI Hotspot Modularization (`src/bin/omega_dashboard/`):** Split `studio.rs` (~2,190L) into `studio/{mod,ui,helpers,tests}.rs` and `agent_panel.rs` (~1,474L) into `agent_panel/{mod,ui,tests}.rs` so every GUI module stays concise (<900 lines).
- **Adversarial Security Regressions (`crates/omega-agent/tests/v66_security_regression.rs`):** Added 5 end-to-end security tests covering conflicting MCP annotations (`readOnlyHint: true` + `destructiveHint: true` -> fail-closed `Destructive`), `--goal` MCP prompt injection & multi-byte CJK truncation, budget-cap enforcement without Verifier leaks, Round 2 follow-up rollback preserving Round 1 verified edits, and `repo_subdir` traversal/`.git`/symlink escape rejection.

## Verification

- `python3 scripts/check-release-version.py v6.6.0`
- `python3 scripts/test-dependency-audit-gate.py` & `cargo deny --manifest-path ./Cargo.toml --all-features --locked check -W unmaintained` & `cargo deny --manifest-path ./bindings/python/Cargo.toml --all-features --locked check -W unmaintained`
- `python3 scripts/test-python-release-workflow.py` & `python3 scripts/test-workflow-security.py` & `python3 scripts/test-install-script.py`
- `cargo fmt --all -- --check` & `rustfmt --edition 2021 --check bindings/python/src/*.rs src/bin/omega_dashboard.rs src/bin/omega_dashboard/*.rs src/bin/omega_dashboard/studio/*.rs src/bin/omega_dashboard/agent_panel/*.rs`
- `cargo check --locked -p omega-cognitive-core --no-default-features` & `cargo check --locked --lib --no-default-features`
- `cargo clippy --locked --workspace --all-targets -- -D warnings` & `cargo clippy --locked --no-default-features --features std,gui --bin omega-dashboard --tests -- -D warnings` & `cargo clippy --locked --all-targets --no-default-features --features msrv -- -D warnings` & `cargo clippy --manifest-path bindings/python/Cargo.toml --locked --all-targets -- -D warnings`
- `RUSTDOCFLAGS="-D rustdoc::broken-intra-doc-links" cargo doc --locked --workspace --no-deps`
- `cargo package --workspace --locked --no-verify --allow-dirty`
- `cargo test --locked --bin omega-kernel`, `cargo test --locked -p omega-cognitive-agent --features http-llm`, `cargo test --locked -p omega-cognitive-cli`, `cargo test --locked --no-default-features --features std,gui --bin omega-dashboard` (17/17), `cargo test --doc --locked --workspace`, Python `pytest bindings/python/tests/test_agent_runtime_v6.py` (7/7), and `python3 scripts/test-benchmark-repo-fix.py -v`
