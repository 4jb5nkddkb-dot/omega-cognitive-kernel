# Release Notes — `v4.2.0` (2026-12-16)

Multi-architecture ARM64 distribution, one-command Control Panel onboarding, and governance hardening release: ships native `linux-aarch64` (Oracle Cloud / ARM64 Linux) and `macos-arm64` (Apple Silicon) release binaries with deterministic `SHA256SUMS.txt` verification, adds the `omega-kernel panel` CLI entrypoint and 3-minute dual-track quickstart, and completes the edge-module & 17-feature matrix audit under `POSITIONING.md`.

## Highlights

### Multi-Arch ARM64 Distribution & Fail-Closed SHA-256 Verification (`#470`, `#471`)
- **Native ARM64 Release Artifacts (`#471`):** Extended `.github/workflows/release.yml` with `build-linux-arm64` (`ubuntu-24.04-arm`) and `build-macos-arm64` (`macos-latest`) jobs plus pre-upload artifact verification and deterministic `SHA256SUMS.txt` generation.
- **Multi-Arch Installer (`#470`):** Upgraded `scripts/install.sh` to auto-detect `linux-x86_64`, `linux-aarch64`, and `macos-arm64` and perform fail-closed SHA-256 verification (`OMEGA_EXPECTED_SHA256`, `OMEGA_CHECKSUMS_FILE`, automatic Release `SHA256SUMS.txt` lookup, and `OMEGA_REQUIRE_SHA256=1`).
- **Release Artifact Validator (`#470`):** Added zero-dependency `scripts/verify-release-artifacts.py` (`generate` & `verify` subcommands for size budgets, `.tar.gz` binary contents, required multi-arch targets, SHA-256 integrity, and host `--version` smoke tests), cross-platform tests (`scripts/test-install-script.py`, `scripts/test-release-artifacts.py`), and [`docs/ARM64_DISTRIBUTION.md`](../ARM64_DISTRIBUTION.md).

### One-Command Control Panel Entrypoint & 3-Minute Dual-Track Onboarding (`#472`)
- **New `omega-kernel panel` CLI Subcommand (`#472`):** Added `src/cli/panel.rs` with automatic `scripts/omega-control-panel.py` discovery (`--repo-root` / `OMEGA_REPO_ROOT` / ancestor walk), `--port`, `--open`, `--sandbox`, and `--check-only [--json]` readiness probes (`0 unsafe`, `0` production `.unwrap()`).
- **Short Launcher & Browser Auto-Open (`#472`):** Added executable `scripts/omega-panel` wrapper and `--open` / `--sandbox` flags + dual-URL startup banner in `scripts/omega-control-panel.py` (10/10 Control Panel unit tests passing).
- **3-Minute Dual-Track Quickstart (`#472`):** Added [`docs/THREE_MINUTE_QUICKSTART.md`](../THREE_MINUTE_QUICKSTART.md) covering Track A (60-second MCP security proxy using built-in `examples/mcp/` configs + `mcp-view`) and Track B (3-minute `omega-kernel panel --open --sandbox` → `Witness #1` early stop → Alaya macro replay).

### Edge Module & 17-Feature Governance Audit (`#473`)
- **3-Question Gate Audit (`#473`):** Added [`docs/MODULE_AND_FEATURE_AUDIT.md`](../MODULE_AND_FEATURE_AUDIT.md) auditing all 5 edge modules (`body/`, `goals/`, `planning/`, `reactor/`, `introspect/` — 7 files / 1,194 lines, 0 internal callers) and all 17 Cargo features with SemVer-safe `v4.x` freeze markings, updated [`docs/BACKLOG_IDEAS.md`](../BACKLOG_IDEAS.md), and completed the `v4.2.0` hardening & adoption roadmap.
