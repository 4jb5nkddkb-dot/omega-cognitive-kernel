# Omega Cognitive Kernel `v5.0.2`

`v5.0.2` is a **safety-loop and standalone usability patch** built directly from live Dell Ubuntu + iPhone Tailscale hardware testing of `v5.0.1`.

## Highlights

- **Unified Default Kill Switch (`#513`):**
  - Added `--state-dir` (default `.omega-runtime`) to `omega-kernel sandbox mcp` and aligned its default kill-switch path with `sandbox console` (`--kill-switch` > `$OMEGA_KILL_SWITCH_FILE` > `<state-dir>/KILL_SWITCH`).
  - Enforced the kill switch before `sandbox mcp --run-preset` execution as well, ensuring one tap of **ABORT** on the mobile console halts both stdio MCP calls and preset runs immediately.
- **End-to-End Mobile HITL Approval Bridge (`#513`):**
  - Wired `SandboxMcpGateway::tool_sandbox_gui_action` directly to persistent Rust `ApprovalStore` (`<state-dir>/approvals.json`).
  - Blocked high-risk GUI actions now automatically create a `Pending` ticket (returning `approval_ticket_id`) so it appears immediately on the iPhone Tailscale console; retrying with the approved ticket UUID atomically consumes it once with exact argument binding and replay protection.
- **Zero-Clone Standalone `sandbox build` (`#513`):**
  - Embedded `deploy/sandbox/{Dockerfile, Dockerfile.desktop-eng, worker-entrypoint.sh}` directly inside the `omega-kernel` binary via `include_str!` and auto-materialize them when running `omega-kernel sandbox build` outside a repository checkout.
- **iPhone Safari UX Polish (`#513`):**
  - Added `env(safe-area-inset-top)` and `calc(96px + env(safe-area-inset-bottom))` padding so Safari's floating bottom address pill never overlaps card action buttons.
  - Added a `localStorage`-persisted 5-second auto-refresh toggle (`自动刷新: 关/开 (5s)`) that automatically pauses while the fullscreen lightbox is open.

## Compatibility

- Fully backward-compatible with `v5.0.0` and `v5.0.1` (`V5ContractManifest` contracts unchanged).
- Verified across Rust `1.89` MSRV, `no_std + alloc`, `wasm32`, `sqlite-bundled`, and Python `3.10`–`3.15` (`PyO3`).
