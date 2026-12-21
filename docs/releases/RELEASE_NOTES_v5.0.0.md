# Omega Cognitive Kernel `v5.0.0`

`v5.0.0` is a **subtraction-first major release** that removes SemVer-frozen orphan modules, freezes four long-term `v5.x` compatibility contracts, folds the hard-isolated Docker sandbox fleet and model-neutral MCP gateway directly into the native Rust `omega-kernel` binary, and delivers a unified Tailscale mobile console with one-tap HITL approvals and emergency kill-switch control.

## Highlights

- **Phase 1 — Pure Pruning & v5.0 Roadmap (`#498`):**
  - Removed four frozen zero-caller orphan modules (`src/body/`, `src/goals/`, `src/planning/`, `src/reactor/`, `-1,125` lines) and folded the standalone `reqwest` Cargo feature into `async`.
  - Published `docs/ROADMAP_v5.0.md` establishing the subtraction-first consolidation plan.
- **Phase 2 — Frozen v5.0 Contracts & `EntropyWatchdog` Wiring (`#499`):**
  - Added `src/contracts.rs` (`no_std + alloc`, `#![forbid(unsafe_code)]`) and `docs/CONTRACTS_v5.0.md` freezing the four `v5.x` contracts (`Policy v5`, `MCP + Sandbox Gateway v5`, `Akashic Ledger & Alaya Macro v5`, `Minimal Core Surface v5`) via `V5ContractManifest::current()` and fail-closed `is_compatible_with()`, mirrored in Python as `v5_contract_manifest()`.
  - Wired `introspect::EntropyWatchdog` directly into `DualBrainRouter` to escalate repetitive low-entropy fast actions (`fast_action_entropy_dead_loop`) to `SlowPlanner` and clear the window on recovery — leaving **zero orphan modules** in `src/`.
- **Phase 3 — Native Rust Sandbox Fleet & MCP Gateway (`#500`):**
  - Ported `omega-sandbox-fleet` and `omega-sandbox-mcp` into native `omega-kernel sandbox` (`build`, `up`, `status`, `run`, `down`, `mcp`) subcommands with zero new external crate dependencies.
  - Backed directly by `V5ContractManifest`, `TokenBook` single-use HITL approval tokens (with replay protection), file-based emergency kill switch, SHA-256 artifact hashing, and SHA-256 hash-chained Akashic JSONL audit logs.
  - Preserves `1..=8` loopback-only (`127.0.0.1`) concurrent workers, zero-credential separation (`audit_no_secret_leak()`), KiCad 6 (`pcbnew`) & KiCad 7+ (`kicad-cli`) compatibility, and streaming `docker exec` `tmpfs` I/O under `--read-only`.
- **Phase 4 — Unified Tailscale Mobile Console & One-Tap HITL (`#501`):**
  - Upgraded `scripts/omega-sandbox-preview.py` into a unified mobile-first Tailscale console with one-tap emergency kill-switch abort/resume (`/api/kill-switch/*`), one-tap HITL ticket approve/deny (`/api/approvals/*`, schema-compatible with Rust `ApprovalStore` and HTTP `409` replay protection), unified `/api/status`, and the 3D/PCB/video artifact gallery.
  - Wired natively into `omega-kernel sandbox console` so fleet, MCP gateway, and mobile console share one CLI entrypoint.

## Breaking Changes

- Removed frozen zero-caller modules `body`, `goals`, `planning`, and `reactor` along with their root `pub use` re-exports.
- Folded the standalone `reqwest` Cargo feature into `async`.

## Compatibility & Deployment Notes

- Retains Docker image tags at `omega-sandbox:v4.4.0` and `omega-sandbox-eng:v4.4.0` so existing Oracle Cloud ARM64 sandbox deployments require zero image rebuild.
- Verified across Rust `1.89` MSRV, `no_std + alloc`, `wasm32`, `sqlite-bundled`, and Python `3.10`–`3.15` (`PyO3`).
