# Omega Cognitive Kernel v6.0.1

Released on 2026-12-25.

`v6.0.1` is a packaging, distribution, CI, and documentation polish release on the `v6.0` Bounded Autonomous Agent series — publishing the refreshed READMEs to crates.io and PyPI, bundling the standalone `omega-agent` CLI in GitHub Release prebuilt archives and `scripts/install.sh`, pruning 15,800+ lines of superseded legacy files, and resolving Rust `1.101` Clippy lints.

## Highlights

### 1. Prebuilt `omega-agent` Distribution & Installer Parity
- Added `omega-agent` (`omega-cognitive-cli`) builds and packaging to `.github/workflows/release.yml` across all 4 release targets (`linux-x86_64`, `linux-aarch64`, `macos-arm64`, `windows-x86_64`), alongside `omega-kernel` and the optional `omega-dashboard` desktop GUI.
- Updated `scripts/install.sh` (and `scripts/test-install-script.py`) to install `omega-agent` automatically beside `omega-kernel` with SHA-256 verification while remaining backward-compatible with older release tarballs.
- Included `LICENSE-MIT`, `LICENSE-APACHE`, and `NOTICE` in Linux/macOS release tarballs.

### 2. Documentation & Registry Metadata Alignment (`#545`)
- Refreshed `bindings/python/PYTHON_README.md` (PyPI homepage description) to document `v6.0.1`, `AgentRuntimeV6`, `v6_contract_manifest()`, and `DualBrainController`.
- Fixed the truncated footer in `README.md` and aligned `ARCHITECTURE.md`, `ROADMAP.md`, `RELEASING.md`, `POSITIONING.md`, `docs/PRODUCT.md`, `docs/INTEGRATING.md`, `docs/CRATES_IO.md`, `docs/PORTABILITY.md`, `docs/ROADMAP_v6.0.md`, and `docs/CONTRACTS_v6.0.md` with the 4-crate `omega-cognitive-{core,agent,cli,kernel}` workspace and `MIT OR Apache-2.0` dual licensing.
- Synced root `pyproject.toml` license metadata and PEP 561 classifiers with `bindings/python/pyproject.toml`.
- Extended `.github/workflows/bump-version.yml` and `.github/workflows/docs-links.yml` to keep all core documentation version strings and relative links verified in CI.

### 3. Repository Pruning & CI Hardening (`#545`, `#546`)
- Fixed `clippy::items_after_test_module` warnings introduced in Rust `1.101` in `src/config.rs` and `src/orchestrator.rs`.
- Removed 15,800+ lines of unreferenced helper scripts, superseded Python sandbox prototypes, the deprecated `v0.4` `omega-audit-panel` binary, historical archive folders (`docs/archive/`, `projects/`, `reports/`, `memory-bank/`), and unused external editor/site tooling while preserving all core crates, CLIs, Python SDK, and the `omega-dashboard` desktop GUI.
- Stabilized `.github/workflows/test-python-native-wheels.yml` on `macos-15-intel`, added `crates/**` path triggers, and disabled self-cancellation on `main` pushes.
