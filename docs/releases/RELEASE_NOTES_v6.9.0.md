# Omega Cognitive Kernel v6.9.0

## Summary

`v6.9.0` delivers **Route A — Agent Real-World Coding Depth** (`#588`, `#589`, `#590`): a zero-dependency multi-language **Repo Map & Symbol Index** integrated into medium/large repository `--goal` exploration; a fail-closed pure-Rust **Unified Diff (`ApplyUnifiedDiff`)** transactional patch engine with exact byte-level rollback checkpoints; bounded multi-protocol **SSE token streaming** (`OpenAI-compatible`, `Anthropic Messages`, `Google Gemini`) wired into an upgraded **Agent Studio Live Telemetry HUD & SSE Console**; fail-closed one-click **GitHub PR creation** (`dry-run` preview + explicit HITL confirmation across CLI, GUI modal, and Python SDK); and a dedicated **Route A adversarial security regression suite** — with **zero new third-party dependencies**, while preserving `no_std`, WASM, Rust 1.89 MSRV (`msrv` & `bindings/python`), Rust 1.95 GUI MSRV (`std,gui`), `#![forbid(unsafe_code)]`, all production files `< 1,000` lines, zero plaintext secret persistence, and clean `cargo deny`.

## Highlights

### 1. Phase 1 — Zero-Dependency Multi-Language Repo Map & Symbol Index (`#588`)
- **Multi-Language Symbol Indexer (`crates/omega-agent/src/repo_map.rs`):** Extracts declarations and signatures across **Rust**, **Python** (preserving type annotations), **JavaScript/TypeScript**, and **Go** with IDF-filtered cross-file inbound reference ranking, strong `--focus` relevance boosting, `char_indices()` UTF-8/CJK boundary safety, strict byte caps, and `GitRepoHandler` containment (`--subdir` traversal fails closed).
- **`--goal` Two-Stage Exploration Integration (`crates/omega-agent/src/runner/goal/{mod,explore}.rs`):** Automatically builds a 6 KiB goal-focused `RepoMap` for medium/large repositories (`> MAX_AUTO_SCAN_FILES`) and injects it into Stage 1 exploration and Stage 2 planning prompts.
- **CLI & Python SDK Surface:** Added `omega-agent repo-map`, converged `omega-kernel agent repo-map`, and `AgentRuntimeV6.build_repo_map(...)` with PEP 561 `.pyi` stubs.

### 2. Phase 2 — Unified Diff Transactional Patches, Bounded SSE Streaming & Agent Studio Live HUD (`#589`)
- **Fail-Closed Unified Diff Engine (`crates/omega-agent/src/repo_fix/unified_diff.rs`, `repo_fix/mod.rs`):** Pure-Rust single-file multi-hunk `@@ ... @@` parser/applier (`MAX_UNIFIED_DIFF_BYTES = 256 KiB`, `MAX_UNIFIED_DIFF_HUNKS = 128`) preserving `\n`/`\r\n` and trailing-newline semantics, allowing unique strong-anchor relocation on minor LLM line-number drift while rejecting mismatched context, ambiguity, binary patches, NUL bytes, and multi-file diff smuggling. Adds `RepoFixAction::ApplyUnifiedDiff` (`ReversibleWrite`) wired into byte-level checkpoints, watched-file tracking, and `--goal` Planner `diffs`.
- **Bounded Multi-Protocol SSE Streaming (`crates/omega-agent/src/http_llm/{mod,sse,tests}.rs`, `reasoning.rs`, `runner/`):** Modularized `http_llm` into focused submodules and added `TokenStreamCallback` / `RepoFixRunHooks.on_token` across **OpenAI-compatible**, **Anthropic Messages**, and **Google Gemini** (`:streamGenerateContent?alt=sse`), enforcing a `256 KiB` single-line DoS cap (`MAX_SSE_LINE_BYTES`) and `4 MiB` total cap with transparent JSON fallback.
- **Agent Studio Live Telemetry HUD & SSE Console (`src/bin/omega_dashboard/studio/{mod,ui,tests}.rs`):** Displays live Phase, Elapsed time, Tokens/Budget, Cost/Budget, and SSE chunk counter badges alongside a rolling UTF-8/CJK-safe `16 KiB` Live LLM Token Output console.

### 3. Phase 3 — Fail-Closed GitHub PR Creation, Python SDK Parity & Adversarial Security Suite (`#590`)
- **Fail-Closed GitHub PR Creation (`crates/omega-agent/src/runner/github_pr.rs`):** Defaults to `dry_run = true` and `confirmed = false`, fails closed unless explicit HITL confirmation is given, refuses protected/detached head branches (`main`/`master`/`HEAD`), validates refs/titles/bodies, invokes `Command::new("gh")` directly with `--flag=value` argv (neutralizing leading-dash flag injection, zero shell), and pipes PR bodies via stdin (`--body-file=-`).
- **Dual CLI, GUI Confirmation Modal & Python Parity:** Added `omega-agent pr-create`, `omega-kernel agent pr-create`, Agent Studio's `"Create GitHub PR…"` HITL confirmation modal (`src/bin/omega_dashboard/studio/pr_modal.rs`), and Python `AgentRuntimeV6.apply_unified_diff(...)` & `AgentRuntimeV6.create_github_pr(...)`.
- **Route A Adversarial Security Suite (`crates/omega-agent/tests/v69_route_a_security_regression.rs`):** Verifies Unified Diff smuggling/symlink/risk-downgrade/rollback defenses, Repo Map symlink/subdir/CJK bounds, SSE oversized-line/malformed-JSON/invalid-UTF-8 DoS defenses, and GitHub PR HITL & flag-injection defenses.

## Verification

- `python3 scripts/check-release-version.py v6.9.0`
- `python3 scripts/test-dependency-audit-gate.py`, `python3 scripts/test-python-release-workflow.py`, `python3 scripts/test-workflow-security.py`, `python3 scripts/test-install-script.py`
- `cargo fmt --all -- --check` & `rustfmt --edition 2021 --check bindings/python/src/*.rs`
- `cargo check --locked -p omega-cognitive-core --no-default-features` & `cargo check --locked --lib --no-default-features`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`, `std,gui`, `msrv`, and `bindings/python`
- `RUSTDOCFLAGS="-D rustdoc::broken-intra-doc-links" cargo doc --locked --workspace --no-deps`
- `cargo package --workspace --locked --no-verify --allow-dirty`
- Full Rust tests (`omega-kernel`, `omega-cognitive-agent --features http-llm` incl. `v69_route_a_security_regression` & live `bwrap`/`docker` escape tests, `omega-cognitive-cli`, `omega-dashboard`, `--doc`), Python `pytest` (10/10), and `scripts/test-benchmark-multilang.py -v`
