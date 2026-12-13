# Omega Cognitive Kernel `v4.1.0` Release Notes

**Release date:** 2026-12-13

## Highlights

`v4.1.0` upgrades the `v4.0.0` Dual-Brain Computer Use runtime with **cross-restart durable Alaya macro persistence**, **live browser CDP/Playwright and Ubuntu AT-SPI subprocess bridge adapters**, a **loopback-only local Ollama `FastActor` preset**, and full **Python `DualBrainController` end-to-end pytest coverage** — all with zero new crate dependencies.

### What's New

- **Durable Alaya Macro Persistence, TTL Lifecycle & Tamper Fail-Closed Validation (`#427`):**
  - Added versioned `AlayaMacroSnapshot` (`no_std + alloc`), `created_at_epoch_secs` / `last_hit_epoch_secs` / `ttl_secs`, `AnchoredMacro::is_expired`, `distill_from_witness_with_ttl`, `lookup_at`, `record_hit_at`, and `prune_expired` in `src/dual_brain.rs`.
  - `AlayaMacroStore::from_snapshot()` enforces fail-closed validation on load, rejecting unknown schema versions, missing witness cycles (`witness_cycle_id == 0`), empty step lists, and any tampered `Destructive` step.
  - Added `FileAlayaMacroStore` (temp file + `sync_all` + atomic `rename`) and `DualBrainRunner::with_macro_store_path(path)` in `src/computer_use.rs` so distilled macros survive process restarts and replay with `0` `SlowPlanner` calls.
- **Python `DualBrainController` Persistence & E2E Coverage (`#427`):**
  - Added `macro_store_path`, `save_macros`, `load_macros`, and `prune_expired_macros` to `DualBrainController` (`bindings/python/src/dual_brain.rs` + synced `.pyi` stubs).
  - Added full end-to-end pytest lifecycle coverage in `test_python_bindings.py` verifying fail-closed `Destructive` blocking, `NotShan -> ShanAgain` distillation, cross-restart reload, tampered disk macro rejection, Prometheus metrics, and file kill switch halting.
- **Live Browser CDP/Playwright, Ubuntu AT-SPI & Local Ollama Bridges (`#428`):**
  - Added `src/computer_use_live.rs` with RAII `SubprocessBrowserBridge` (2 MiB line cap, automatic child cleanup), fail-closed `BrowserBridgeTarget` (`http://`/`https://` only, domain allowlist defaulting to loopback), `UbuntuAtSpiSubprocessBackend`, and loopback-only `OllamaFastActorConfig`.
  - Added `scripts/cdp-bridge-helper.py` and `examples/live_dual_brain_ollama_demo.rs` (offline dry-run default; `--live-cdp` drives real Chromium).
- **Engineering Assessment Archive (`#426`):**
  - Archived `reports/comprehensive-assessment-2026-12-13.md` tracking evolution from `v1.8.1` (`8.1/10`) to `v4.0.0` (`8.7/10`).
