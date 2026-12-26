# Omega Cognitive Kernel v6.3.0

## Summary

`v6.3.0` delivers the complete **v6.3 P0 + P1 + P2 milestone**: real medium/large-repository exploration (`ListFiles`, `SearchRepo`, `CreateFile` with transactional directory rollback, and two-stage `--goal` synthesis) (`#555`), an `Agent v6` desktop operator console with one-click HITL Approve/Deny inside `omega-dashboard` (`#556`), and native Anthropic Messages API & Google Gemini API HTTP reasoning adapters with unified `--llm-provider` CLI support (`#557`) — all with zero new third-party dependencies, 100% public API compatibility, and full `no_std` / Rust 1.89 MSRV preservation.

## Highlights

### 1. Medium/Large-Repo Exploration, `CreateFile` Rollback & Modular Runner (`#555`)
- Added 3 typed, security-hardened `RepoFixAction` variants and `GitRepoHandler` primitives (`crates/omega-agent/src/repo_fix.rs`):
  - `ListFiles` (`Read`): symlink-safe, `.git`/build-artifact-filtered repository file listing (hard cap 512).
  - `SearchRepo` (`Read`): zero-shell, zero-regex (ReDoS-free) bounded UTF-8 literal search returning `RepoSearchMatch`.
  - `CreateFile` (`ReversibleWrite`): atomic `OpenOptions::create_new(true)` creation via `resolve_safe_new_path` (blocks existing files, `..`, `.git/`, symlink ancestors, and `>256 KiB` payloads) with transactional checkpoint rollback removing both the created file and newly created empty parent directories.
- Upgraded `run_repo_fix_goal` (`crates/omega-agent/src/runner/goal.rs`) to capture `--test-cmd` failure output before file selection, keep small repos (`<= 12` files) on a zero-extra-turn relevance-ranked fast path, and run Stage 1 (`list_files` + `search_repo` + relevance backfill) → Stage 2 (`patches` + optional `creates`) for medium/large repos (`> 12` files).
- Split `crates/omega-agent/src/runner.rs` (1,309L) into `crates/omega-agent/src/runner/{mod,goal,tests}.rs`.

### 2. Desktop GUI `Agent v6` PlanGraph & HITL Operator Panel (`#556`)
- Added the **`Agent v6`** tab to `omega-dashboard` (`src/bin/omega_dashboard/agent_panel.rs`, wired into `src/bin/omega_dashboard.rs`):
  - Opens persisted `PlanGraph` state JSON files with native dialogs, manual refresh, and 2-second auto-refresh.
  - Displays `AutonomyLevel`, node completion pills, `Replans used/max`, live `WorldState` revision & SHA-256 fingerprint, topologically ordered DAG node badges, collapsible `omega-agent top` ASCII snapshot, and recent execution logs.
  - Surfaces `WaitingApproval` nodes in a dedicated HITL banner with one-click **Approve & Resume** (`resume_repo_fix_hitl`, failing closed if repo path is unset) and **Deny (Fail-Closed)** (`deny_repo_fix_hitl`).
- Replaced the hardcoded `v0.5.4` footer with dynamic `env!("CARGO_PKG_VERSION")` and `MIT OR Apache-2.0`.

### 3. Native Multi-Provider HTTP Reasoning: OpenAI, Ollama, Anthropic & Gemini (`#557`)
- Added `LlmApiProtocol` (`OpenAiCompatible`, `AnthropicMessages`, `GoogleGemini`) in `crates/omega-agent/src/reasoning.rs` and implemented native wire adapters in `crates/omega-agent/src/http_llm.rs` (plus `HttpLlmConfig` / `HttpLlmBackend` aliases and `::anthropic(model)` / `::gemini(model)` constructors):
  - **Anthropic Messages API** (`/v1/messages`, `x-api-key`, `anthropic-version: 2023-06-01`, `max_tokens` default `4096`, multi-block text joining, `input_tokens`/`output_tokens` cost accounting).
  - **Google Gemini API** (`/v1beta/models/{model}:generateContent`, `x-goog-api-key` header never leaked in URL query strings, fail-closed model-segment path traversal check, `systemInstruction` + `usageMetadata` cost accounting).
- Added `--llm-provider <auto|openai|anthropic|gemini>` to `fix-repo` and `resume` across both `omega-agent` and `omega-kernel agent` via shared `resolve_cli_llm_options` (automatically selecting official HTTPS endpoints and `OPENAI_API_KEY` / `ANTHROPIC_API_KEY` / `GEMINI_API_KEY`).

## Verification

- `python3 scripts/check-release-version.py v6.3.0`
- `python3 scripts/test-python-release-workflow.py` & `python3 scripts/test-workflow-security.py` & `python3 scripts/test-install-script.py`
- `cargo fmt --all -- --check`
- `cargo check --locked -p omega-cognitive-core --no-default-features` & `cargo check --locked --lib --no-default-features`
- `cargo clippy --locked --workspace --all-targets -- -D warnings` & `cargo clippy --locked --no-default-features --features std,gui --bin omega-dashboard --tests -- -D warnings`
- `cargo clippy --locked --manifest-path bindings/python/Cargo.toml --all-targets -- -D warnings`
- `RUSTDOCFLAGS="-D rustdoc::broken-intra-doc-links" cargo doc --locked --workspace --no-deps`
- `cargo package --workspace --locked --no-verify`
- `cargo test --locked -p omega-cognitive-agent --features http-llm` (47/47), `cargo test --locked --no-default-features --features std,gui --bin omega-dashboard` (3/3), `cargo test --doc --locked --workspace` (8/8), and `python3 scripts/test-benchmark-repo-fix.py -v` (3/3)
