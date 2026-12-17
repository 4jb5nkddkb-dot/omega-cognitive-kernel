# Release Notes — `v4.1.3` (2026-12-16)

Entropy-reduction and Dual-Brain ergonomics release: eliminates trailing steps on both first-run Witness distillation and Alaya macro replay, modularizes `src/computer_use/` and the local Control Panel UI templates, archives legacy docs with a layered index, and removes Docker Hub rate-limit flakiness from security CI.

## Highlights

### Zero-Tail Dual-Brain Early-Stop Circuit Breakers (`#463`, `#465`)
- **Alaya Macro Replay Completion (`#463`):** Added `DualBrainRunner::has_pending_macro_steps()` so live replay runs halt immediately once the last `execute_alaya_macro` step passes verification, surfacing the green Control Panel banner `提前收工：阿赖耶宏复现完成`.
- **First-Run Witness Distillation Completion (`#465`):** `examples/live_dual_brain_ollama_demo.rs` now stops cleanly as soon as a verified `Witness` cycle completes (`witness_cycle_id.is_some()` and `matched_expected == Some(true)`), surfacing `提前收工：见证闭环已达成` in the Control Panel without wasting trailing LLM turns.

### Codebase & Documentation Entropy Reduction (`#466`, `#468`)
- **Modular `src/computer_use/` (`#466`):** Refactored the 2,652-line `src/computer_use.rs` monolith into focused submodules (`mod.rs`, `storage.rs`, `target.rs`, `providers.rs`, `runner.rs`, `tests.rs`) with every production file under 800 lines, 100% backward-compatible `pub` exports, `0 unsafe`, and `0` production `.unwrap()`.
- **Externalized Control Panel HTML Templates (`#468`):** Extracted `HTML_PAGE` and `SANDBOX_HTML` from `scripts/omega-control-panel.py` (1,433 -> 631 lines) into `scripts/control_panel_ui/index.html` and `scripts/control_panel_ui/sandbox.html`, preserving zero external dependencies (Python stdlib only) and byte-for-byte identical output.
- **Layered `docs/` Navigation & Archiving (`#468`):** Moved 5 completed legacy phase docs into `docs/archive/`, updated all cross-references across the repository, and added [`docs/README.md`](../README.md) as a layered documentation entrypoint.

### Roadmap & Security CI Hardening (`#464`, `#467`)
- **Hardening & Adoption Roadmap (`#464`):** Initiated `projects/v4.2-hardening-and-adoption/ROADMAP.md` aligning `v4.1.3` -> `v4.2.0` work with `POSITIONING.md`.
- **Docker-Free Dependency Audit CI (`#467`):** Switched `.github/workflows/security-audit.yml` to install `cargo-deny` directly via Cargo with `--locked`, permanently removing Docker Hub 429 rate-limit failures from PR checks.
