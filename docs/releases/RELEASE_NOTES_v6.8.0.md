# Omega Cognitive Kernel v6.8.0

## Summary

`v6.8.0` delivers the **Live Hard-Sandbox Verification, Multi-Language Bugfix Benchmark & Architecture Consolidation** milestone (`#584`, `#585`, `#586`): real kernel/container escape-prevention & `L4SandboxUnattended` end-to-end verification across Linux `Bubblewrap`, `Docker`, and macOS `Seatbelt` enforced in multi-OS CI; non-root Docker `--user <uid>:<gid>` hardening (zero `unsafe`) and canonical macOS Seatbelt path rules; a reproducible 3-language (`Python`, `Rust`, `JavaScript / Node.js`) real bugfix benchmark suite with automated JSON/Markdown reporting and CI regression coverage; hotspot modularization across CLI args, `--goal`, sandbox, and runtime MCP transports; and `zbus` upgrade resolving `RUSTSEC-2026-0740` — while preserving `no_std`, WASM, Rust 1.89 MSRV (`msrv` & `bindings/python`), Rust 1.95 GUI MSRV (`std,gui`), `#![forbid(unsafe_code)]`, zero plaintext secret persistence, and clean `cargo deny`.

## Highlights

### 1. Phase 1 — Hotspot Modularization, MCP Transport Symmetry & `RUSTSEC-2026-0740` Fix (`#584`)
- **Modularized 4 Remaining Production Hotspots (zero API/CLI changes):**
  - `src/cli/args.rs` (1,233L) -> `src/cli/args/{mod,agent,mcp,runtime}.rs` (all ≤ 441L).
  - `crates/omega-agent/src/runner/goal.rs` (1,088L) -> `crates/omega-agent/src/runner/goal/{mod,explore,plan_builder,mcp_context}.rs` (all ≤ 415L).
  - `crates/omega-agent/src/sandbox.rs` (1,079L) -> `crates/omega-agent/src/sandbox/{mod,spec,tests}.rs` (all ≤ 561L).
  - `src/runtime/mcp_client/mod.rs` (1,074L) -> extracted `src/runtime/mcp_client/transport.rs` (485L) with WASI `#[cfg(any(unix, windows))]` portability, matching `crates/omega-agent/src/mcp/{mod,transport,tests}.rs`.
- **Security Patch (`Cargo.lock`):** Upgraded `zbus` `6.9.0 -> 6.11.0` to resolve `RUSTSEC-2026-0740`.

### 2. Phase 2 — Live OS/Container Hard-Sandbox Escape Tests & Multi-OS CI (`#585`)
- **Real Kernel/Container Enforcement Suite (`crates/omega-agent/tests/v68_live_sandbox_escape_tests.rs`):** Enforced fail-closed in CI via `OMEGA_REQUIRE_LIVE_SANDBOX=bwrap|seatbelt|docker` across 4 end-to-end proofs:
  1. Workspace writes succeed while writes to host `$HOME` and `/usr` fail, `$HOME/.ssh` canary reads fail, ambient secrets (`OMEGA_LIVE_CANARY_SECRET`, `OPENAI_API_KEY`) are scrubbed, and a live host `127.0.0.1` TCP listener receives **0 connections**.
  2. Real wall-clock timeout hard-kills sleeping child processes and removes ephemeral Docker containers with zero leaks.
  3. Signed `L4SandboxUnattended` `PlanGraph` autonomously executes `repro -> inspect -> patch -> verify_tests` inside the live hard sandbox while pausing fail-closed at `Destructive` `git_push`.
  4. `SkillSynthesizer::with_sandbox` runs pure Python unit tests inside the live hard sandbox and registers SHA-256-sealed tools.
- **Production Hardening Uncovered by Live Runs (`crates/omega-agent/src/sandbox/`):**
  - **Non-Root Docker `--user <uid>:<gid>`:** Uses pure-`std` `std::os::unix::fs::MetadataExt` (zero `unsafe`) so `--cap-drop=ALL` containers run non-root and read/write host-owned `/workspace` and `0o700` synthesized-skill dirs cleanly.
  - **macOS Seatbelt Canonical Paths:** Emits canonicalized `/private/var` paths alongside raw paths so macOS symlinked temp workspaces match Seatbelt kernel rules accurately.
  - **Fast Docker Probe (`#586`):** Switched `probe_docker()` from `docker info` (3s cap) to lightweight `docker version --format {{.Server.Version}}` RPC (8s cap) to eliminate concurrent busy-CI timeouts.
- **Dedicated Multi-OS CI Jobs (`.github/workflows/ci.yml`):** Added `live-sandbox-linux` (`ubuntu-latest`: live `bwrap` + live `docker`) and `live-sandbox-macos` (`macos-latest`: live native `/usr/bin/sandbox-exec`).

### 3. Phase 3 — Multi-Language Real Bugfix Benchmark Suite & CI Regression (`#586`)
- **3-Language End-to-End Benchmark (`scripts/benchmark-multilang-repo-fix.py`, `docs/BENCHMARK_MULTILANG.md`):** Drives compiled `omega-agent fix-repo --goal` (zero hand-crafted `plan.json`) across **Python** (`unittest`), **Rust** (`cargo test --quiet`), and **JavaScript / Node.js** (`node --test`):
  - Multi-file fixes across all 3 ecosystems verifying `--branch auto`, scoped `--commit-message`, and `--pr-summary-out`.
  - Real rollback + `NegativeConstraint` persistence + Verifier-gated `PlanPatch` self-healing in both Python and Rust.
  - Cold vs. Warm `HybridMemoryStore` A/B measuring `1 -> 0` rollbacks, `1 -> 0` replans, and **53.7% token savings**.
  - JavaScript `Destructive` `git_push` fail-closed HITL pause under default `L2BoundedReversible`.
  - Structured JSON (`omega.multilang_benchmark.v1`) and Markdown reporting supporting both `--mode mock-http` (CI) and `--mode live` (any real LLM) plus `--sandbox`.
- **CI Regression (`scripts/test-benchmark-multilang.py`, `.github/workflows/ci.yml`):** Verifies 7/7 pass across all 3 languages plus live `bwrap` hard-sandbox execution on Linux.

## Verification

- `python3 scripts/check-release-version.py v6.8.0`
- `python3 scripts/test-dependency-audit-gate.py` & `cargo deny --manifest-path ./Cargo.toml --all-features --locked check -W unmaintained` & `cargo deny --manifest-path ./bindings/python/Cargo.toml --all-features --locked check -W unmaintained`
- `python3 scripts/test-python-release-workflow.py` & `python3 scripts/test-workflow-security.py` & `python3 scripts/test-install-script.py`
- `cargo fmt --all -- --check` & `rustfmt --edition 2021 --check bindings/python/src/*.rs`
- `cargo check --locked -p omega-cognitive-core --no-default-features` & `cargo check --locked --lib --no-default-features`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`, `std,gui`, `msrv`, and `bindings/python`
- `RUSTDOCFLAGS="-D rustdoc::broken-intra-doc-links" cargo doc --locked --workspace --no-deps`
- `cargo package --workspace --locked --no-verify --allow-dirty`
- Full Rust tests (`omega-kernel`, `omega-cognitive-agent --features http-llm`, live `bwrap` + live `docker` escape tests, `omega-cognitive-cli`, `omega-dashboard` 18/18, `--doc`), Python `pytest` (8/8), `scripts/test-benchmark-repo-fix.py -v` (3/3), and `scripts/test-benchmark-multilang.py -v` (3/3 incl. live `bwrap`)
