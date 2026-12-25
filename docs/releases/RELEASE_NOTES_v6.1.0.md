# Omega Cognitive Kernel v6.1.0

## Summary

`v6.1.0` delivers the **P1 + P2 post-v6.0 roadmap**: real OpenAI-compatible & Ollama HTTP reasoning support in `omega-agent`, a standardized end-to-end repository bug-fixing benchmark harness (`scripts/benchmark-repo-fix.py`), a converged `omega-kernel agent` unified CLI entry point, and modularization of all 5 remaining 1,200+ line Rust hotspot files — with zero new third-party dependencies and 100% public API compatibility.

## Highlights

### 1. Real OpenAI-Compatible / Ollama HTTP Reasoning Backend (`omega-cognitive-agent`)
- Added opt-in `http-llm` feature in `crates/omega-agent/Cargo.toml` reusing the workspace-locked `ureq 3.6` + `rustls 0.23` (preserving Rust 1.89 MSRV and minimal `std` / `no_std` boundaries).
- Implemented `OpenAiCompatibleBackend` and `OpenAiCompatibleConfig` (`crates/omega-agent/src/http_llm.rs`) implementing `ReasoningBackend`:
  - Fail-closed HTTPS transport for non-loopback hosts (loopback `localhost` / `127.0.0.1` / `[::1]` allowed automatically for local Ollama; explicit `--allow-insecure-http` required otherwise), zero HTTP redirects (`max_redirects(0)`), `4 MiB` response body cap, and redacted `Debug` API key formatting.
  - Exponential retry backoff on `429`/`5xx`/transport errors, JSON schema-repair prompt forwarding, and accurate token + micro-USD cost accounting.

### 2. Live LLM + Persistent `HybridMemoryStore` Wiring & Repo-Fix Benchmark Harness
- Extended `omega-agent fix-repo` with `--memory`, `--llm-base-url`, `--llm-model`, `--verifier-model`, `--llm-api-key-env`, `--llm-timeout-secs`, `--llm-input-cost-micros-per-1k`, `--llm-output-cost-micros-per-1k`, `--allow-insecure-http`, and `--skip-verifier` (100% backwards-compatible).
- Added [`scripts/benchmark-repo-fix.py`](../../scripts/benchmark-repo-fix.py) and [`docs/BENCHMARK_REPO_FIX.md`](../BENCHMARK_REPO_FIX.md) evaluating the compiled `omega-agent` binary across 6 real Git repository scenarios (7 task runs including paired Cold vs. Warm memory A/B, checkpoint rollback + HTTP LLM replan + independent Verifier, and default `L2BoundedReversible` HITL gating on destructive `git_push`), supporting both `--mode live` (Ollama / OpenAI-compatible APIs) and `--mode mock-http` (deterministic loopback regression wired into CI).

### 3. Converged `omega-kernel agent` CLI Entry Point
- Added `omega-kernel agent <contract|autonomy-check|plan-validate|fix-repo|world-inspect|memory-consolidate|top|collab-serve>` (`src/cli/agent.rs`), giving operators a single unified CLI surface across Tracks A, B, and C while preserving the standalone lightweight `omega-agent` binary.
- Forwarded `omega-agent?/http-llm` through root `Cargo.toml`'s `ureq` feature via weak dependency syntax.

### 4. Modularization of 5 Core Rust Hotspot Files (>1,200 Lines)
- Split `src/api/mod.rs` (1,458L), `src/cli/sandbox/console.rs` (1,429L), `src/l0/observer.rs` (1,427L), `crates/omega-agent/src/memory.rs` (1,299L), and `src/adaptive/scoped.rs` (1,239L) into 19 focused submodules while preserving every public path, re-export, and `#[cfg]` boundary.

## Verification

- `python3 scripts/check-release-version.py v6.1.0`
- `cargo fmt --all -- --check`
- `cargo clippy --locked --workspace --all-targets -- -D warnings` (plus `--features async`, `--features sqlite-bundled`, `--no-default-features --features msrv`)
- `RUSTDOCFLAGS="-D rustdoc::broken-intra-doc-links" cargo doc --locked --workspace --no-deps`
- `cargo package --workspace --locked --no-verify`
- `cargo test --locked --workspace` & `cargo test --doc --locked --workspace`
- `python3 scripts/test-benchmark-repo-fix.py -v` (`7/7` pass, Cold→Warm token savings `69.8%`, HITL gate verified)
