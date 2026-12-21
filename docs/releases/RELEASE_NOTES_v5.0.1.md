# Omega Cognitive Kernel `v5.0.1`

`v5.0.1` is a focused **single-binary usability patch** that embeds the unified Tailscale mobile console directly inside the Rust `omega-kernel` binary so standalone release archives work out-of-the-box with zero Python or repository checkout dependency.

## Highlights

- **Embedded Pure-Rust Tailscale Mobile Console (`#503`):**
  - Replaced the external `scripts/omega-sandbox-preview.py` launch in `omega-kernel sandbox console` with an embedded pure-Rust HTTP/1.1 server (`src/cli/sandbox/console.rs`, zero new external crate dependencies).
  - Works out-of-the-box from any extracted standalone release tarball (Linux `x86_64` / `aarch64`, macOS, Windows) without cloning the repository or installing Python.
  - Preserves all `v5.0.0` mobile console capabilities:
    - Security-first `--bind auto` resolving local Tailscale IPv4 (`100.x.y.z`) or `127.0.0.1` loopback fallback (never binds public wildcard by default).
    - One-tap Emergency Kill Switch (`GET /api/kill-switch`, `POST /api/kill-switch/trip`, `POST /api/kill-switch/clear`).
    - One-tap Mobile HITL Approvals backed directly by Rust `ApprovalStore` (`GET /api/approvals`, `POST /api/approvals/<uuid>/approve|deny`, returning HTTP `409 Conflict` on replay or expired tickets).
    - 3D / PCB / Video Artifact Gallery (`GET /api/artifacts`, `GET /files/<name>`) with strict path-traversal and extension-allowlist protection.
    - Unified `GET /api/status` reporting `"engine": "rust-native"`.
  - Updated `tests/cli_sandbox.rs` to verify standalone execution of `omega-kernel sandbox console --dry-run` from an isolated temporary directory outside any git checkout.

## Compatibility

- Fully backward-compatible with `v5.0.0` (`V5ContractManifest` contracts unchanged; existing CLI flags including `--repo-root` accepted for compatibility).
- Verified across Rust `1.89` MSRV, `no_std + alloc`, `wasm32`, `sqlite-bundled`, and Python `3.10`–`3.15` (`PyO3`).
