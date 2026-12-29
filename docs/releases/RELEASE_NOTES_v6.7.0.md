# Omega Cognitive Kernel v6.7.0

## Summary

`v6.7.0` delivers the **Hard Sandbox Isolation, Architecture Slimming & 4-Target Release Parity** milestone (`#579`, `#580`, `#581`, `#582`): a zero-new-dependency pluggable OS/container hard sandbox (`Bubblewrap` on Linux, `Seatbelt` on macOS, ephemeral `Docker` containers) that enforces real `L4SandboxUnattended` fail-closed gating across Rust, both CLIs, `Agent Studio` GUI, and the Python SDK; hotspot modularization across `omega-dashboard`, `runner`, and `mcp`; elimination of the Linux `ha::lease` TLS POST test flake; full 4-platform `omega-dashboard` binary packaging (`linux-x86_64`, `linux-aarch64`, `macos-arm64`, `windows-x86_64`); and a dedicated adversarial hard-sandbox & L4 security regression suite — while preserving `no_std`, WASM, Rust 1.89 MSRV (`msrv` & `bindings/python`), Rust 1.95 GUI MSRV (`std,gui`), `#![forbid(unsafe_code)]`, zero plaintext secret persistence, and clean `cargo deny`.

## Highlights

### 1. Reliability & Full 4-Target `omega-dashboard` Release Packaging (`#579`)
- **Zero-Flake `ha::lease` TLS Mock Servers (`src/ha/lease/tests.rs`):** Fixed the Linux TCP RST race in `spawn_test_tls_server` / `spawn_http_server` by draining `Content-Length` POST request bodies and completing TLS `flush()` + `send_close_notify()` + `Shutdown::Write` before socket teardown (verified 30/30 consecutive runs).
- **Universal GUI Release Packaging (`.github/workflows/release.yml`):** Added `omega-dashboard` GUI binary compilation and packaging to `build-linux-arm64` and `build-macos-arm64` so every GitHub Release platform archive bundles `omega-kernel`, `omega-agent`, and `omega-dashboard`.

### 2. Phase 1 — Pluggable OS/Container Hard Sandbox & Real L4 Wiring (`#580`)
- **Pure-`std` `CommandSandbox` (`crates/omega-agent/src/sandbox.rs`):** Added `SandboxMode` (`host`, `auto`, `bwrap`, `seatbelt`, `docker`), `SandboxBackendKind`, `SandboxConfig`, `probe_available_sandboxes`, and `CommandSandbox`:
  - Strict `is_hard_sandbox()` invariant: returns `true` **only** when an OS/container backend (`Bubblewrap` | `Seatbelt` | `Docker`) is active **and** `allow_network == false`.
  - Strips ambient host environment variables (`--clearenv` / `Command::env_clear()`), blocks credential stores (`.ssh`, `.aws`, `.gnupg`, `.kube`, `.config/gh`, `.netrc`) in macOS Seatbelt profiles, and enforces `--rm --init --read-only --cap-drop=ALL --security-opt=no-new-privileges:true --network=none --pids-limit --memory` with forced timeout container cleanup in Docker.
  - Explicitly requesting an unavailable backend fails closed with `OmegaError::Config` (never silently downgrading to `Host`).
- **End-to-End Integration (`repo_fix`, `orchestrator`, `omega-cli`, `omega-kernel`, `omega-dashboard`):** Wired `CommandSandbox` into `GitRepoHandler` (`NodeActionHandler::in_hard_sandbox()`), `SandboxedPythonTestRunner`, `SkillSynthesizer::with_sandbox`, `RepoFixOptions`, CLI `--sandbox` / `--sandbox-image` / `sandbox-probe`, and `Agent Studio` GUI sandbox controls with persisted non-secret preferences.

### 3. Phase 2 — Architecture Slimming & Hotspot Modularization (`#581`)
- **`omega-dashboard` (`src/bin/omega_dashboard/`):** Slimmed `omega_dashboard.rs` from 1,398 to 724 lines by extracting `kernel_lab.rs` and `settings_panel.rs`.
- **`omega-agent` Runner & MCP (`crates/omega-agent/src/`):** Slimmed `runner/mod.rs` from 1,318 to 799 lines by extracting `runner/mcp_bridge.rs` and `runner/git_workflow.rs`, and split `mcp.rs` (1,088 lines) into `mcp/{mod,transport,tests}.rs` with 100% public API compatibility.

### 4. Phase 3 — Python SDK Hard-Sandbox Parity, Rolling Tail Cap & Security Suite (`#582`)
- **Python SDK Parity (`bindings/python/`):** Added `sandbox_mode="host"`, `sandbox_image=None`, and `sandbox_allow_network=False` to `AgentRuntimeV6.run_repo_fix_plan` and `resume_hitl`, plus `probe_available_sandboxes()`, with updated PEP 561 `.pyi` stubs and `pytest` coverage (`8/8`).
- **Adversarial Hard-Sandbox & L4 Security Regression Suite (`crates/omega-agent/tests/v67_sandbox_security_regression.rs`):** Added 5 dedicated tests proving `L4SandboxUnattended` fails closed on `Host` and networked sandboxes without file mutation and unlocks only under no-network hard sandboxes (while retaining scope, `Destructive` HITL, and kill-switch overrides), blocking Docker/Seatbelt/NUL injection and ambient secret leaks, enforcing timeouts and bounded output caps, enforcing `SkillSynthesizer` static audit & `0o700` temp-dir cleanup, and rejecting unavailable backends fail-closed.
- **Rolling Tail Stream Hardening (`crates/omega-agent/src/sandbox.rs`):** Upgraded `read_capped_stream` to a lazily-grown rolling ring buffer strictly capped at `MAX_SANDBOX_STREAM_BYTES` (256 KiB), eliminating spurious `SIGPIPE` kills on verbose test suites while preserving true final error output with bounded memory.

## Verification

- `python3 scripts/check-release-version.py v6.7.0`
- `python3 scripts/test-dependency-audit-gate.py` & `cargo deny --manifest-path ./Cargo.toml --all-features --locked check -W unmaintained` & `cargo deny --manifest-path ./bindings/python/Cargo.toml --all-features --locked check -W unmaintained`
- `python3 scripts/test-python-release-workflow.py` & `python3 scripts/test-workflow-security.py` & `python3 scripts/test-install-script.py`
- `cargo fmt --all -- --check` & `rustfmt --edition 2021 --check bindings/python/src/*.rs`
- `cargo check --locked -p omega-cognitive-core --no-default-features` & `cargo check --locked --lib --no-default-features`
- `cargo clippy --locked --workspace --all-targets -- -D warnings` & `cargo clippy --locked --no-default-features --features std,gui --bin omega-dashboard --tests -- -D warnings` & `cargo clippy --locked --all-targets --no-default-features --features msrv -- -D warnings` & `cargo clippy --manifest-path bindings/python/Cargo.toml --locked --all-targets -- -D warnings`
- `RUSTDOCFLAGS="-D rustdoc::broken-intra-doc-links" cargo doc --locked --workspace --no-deps`
- `cargo package --workspace --locked --no-verify --allow-dirty`
- `cargo test --locked --bin omega-kernel`, `cargo test --locked -p omega-cognitive-agent --features http-llm`, `cargo test --locked -p omega-cognitive-cli`, `cargo test --locked --no-default-features --features std,gui --bin omega-dashboard` (18/18), `cargo test --doc --locked --workspace`, Python `pytest bindings/python/tests/test_agent_runtime_v6.py` (8/8), and `python3 scripts/test-benchmark-repo-fix.py -v`
