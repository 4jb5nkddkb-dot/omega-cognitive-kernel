# Release Notes — `v4.1.2` (2026-12-16)

Hardware-verified baseline release for Track B (Dual-Brain Computer Use + Local Control Panel + Runtime Alaya Skill Distillation), alongside Cline hook hardening and `ureq 3.6` WASM portability updates.

## Highlights

### Live Dual-Brain Computer Use & Runtime Alaya Macro Distillation (`#435`, `#436`, `#444`–`#447`, `#455`, `#458`, `#460`, `#461`)
- **Multi-Provider Failover & Hedged Racing:** Added `FallbackSlowPlanner` with sequential failover and optional hedged racing (`--backup-slow-model`, `--slow-hedge-secs`) across cloud SlowPlanners (e.g., NVIDIA NIM + Moonshot Kimi).
- **Stateful Multi-Step Execution & Schema Normalization:** `DualBrainRunner` now tracks bounded `recent_steps` history (including `execute_alaya_macro` steps) across turns and feeds it to both `FastActor` and `SlowPlanner`, while normalizing separate `"text"` / `"value"` fields into `selector=value` for `type` actions.
- **Anchor Sync, `read_dom` Verification & Circuit Breakers:** `BrowserBridgeTarget` syncs post-error anchors accurately, treats `read_dom` as inherently non-mutating, and `examples/live_dual_brain_ollama_demo.rs` stops early on Kill Switch `Halted`, 2 consecutive verified `read_dom` steps on a stable anchor, or 3 consecutive identical no-op steps.
- **Playwright CDP Bridge Tuning:** Raised configurable navigation (`30s`, `OMEGA_CDP_NAV_TIMEOUT_MS`) and click/fill (`15s`, `OMEGA_CDP_ACTION_TIMEOUT_MS`) timeouts, deduplicated unchanged `snapshot_dom` screenshots, and verified end-to-end `Shan -> NotShan -> ShanAgain + Witness -> Alaya macros.json` distillation and replay on real Ubuntu hardware.

### Localhost-Only Dual-Brain Control Panel & Built-In Practice Sandbox (`#448`, `#451`, `#452`, `#454`, `#456`, `#457`, `#459`, `#460`)
- **Zero-Dependency Operator UI (`scripts/omega-control-panel.py`):** Loopback-only (`127.0.0.1`) control panel with in-memory subprocess API key injection, reload secret masking (`Cache-Control: no-store`, `autocomplete="new-password"`), automatic prebuilt binary reuse, one-click **一键编译 Release**, `/api/health` pre-flight probes, step verification badges, circuit-breaker stop banners, one-click run cleanup, and CI-verified stdlib tests (`scripts/test-control-panel.py`).
- **Built-In Multi-Step Practice Sandbox (`/sandbox`):** Interactive 11-control ticket queue & reply sandbox served directly on `127.0.0.1:8787/sandbox` with deterministic DOM hash transitions and an intentional high-risk wipe target for testing Manas guardrails and Kill Switch.
- **Quickstart Documentation:** Added [`docs/CONTROL_PANEL_QUICKSTART.md`](../CONTROL_PANEL_QUICKSTART.md).

### Manas Channel-Corruption Guardrail, Cline Hooks & Dependencies (`#449`, `#450`, `#453`)
- **Cross-Channel Corruption Guard:** Added `no_std + alloc` `detect_action_corruption` in `src/dual_brain.rs`, wired into `DualBrainRouter`, `AllowlistedCliTarget` (with opt-in `.with_verify_local_paths(bool)`), and the Control Panel form validator.
- **Cline Hooks Hardening:** Hardened `hooks/cline/` with protected-branch push guards, protocol isolation, `TaskComplete` fixes, and worktree install support.
- **Dependencies:** Upgraded `ureq` to `3.6.0` (`ring` + `rustls-webpki-roots`) for `wasm32-wasip1` portability (`#449`) and refreshed `tonic`, `notify`, `notify-types`, and `chrono`.
