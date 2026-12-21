# Backlog Ideas ("Idea Freezer")

Ideas that are interesting or ambitious, but **paused** under [`POSITIONING.md`](../POSITIONING.md) so `main` stays focused on Track A (MCP safety proxy for coding agents) and Track B (live dual-brain browser loop).

**Rule:** Log any new side-quest here in 3 lines (Idea, Why Parked, Unfreeze Trigger) instead of opening a feature branch. Review once after each minor/major release.

---

## Parked Ideas

### 1. Full Ubuntu Desktop Takeover (`atspi-bridge-helper.py` + Real Region Vision)
- **Idea:** Ship a `python3-pyatspi` D-Bus helper and local window-region visual encoder to drive native Ubuntu desktop apps (Nautilus, LibreOffice, etc.).
- **Why Parked:** Live Playwright/CDP browser loop (Track B) must be battle-tested on real hardware first; desktop AT-SPI adds OS/DE fragmentation before browser workflows are rock-solid.
- **Unfreeze Trigger:** Track B achieves reliable multi-step live browser runs with real Ollama + SlowPlanner + Alaya macro replay.

### 2. Multi-Node HA Cluster Failover & Split-Brain Testing
- **Idea:** Full distributed lease failover chaos tests and multi-region cluster orchestration on top of `src/ha/lease.rs`.
- **Why Parked:** Current target users run single-host or gateway-per-team deployments; distributed consensus is high-complexity scope creep right now.
- **Unfreeze Trigger:** Real production multi-node MCP proxy deployment requires active-passive failover.

### 3. "Omega OS" / Standalone Agent IDE or Kanban UI
- **Idea:** Build a full desktop agent workspace, chat interface, or multi-agent task board.
- **Why Parked:** Explicitly violates Non-Goal #1 in `POSITIONING.md`; Cline, Claude Code, and Cursor already own the front-line UI surface.
- **Unfreeze Trigger:** Never inside `omega-cognitive-kernel` (would require a separate downstream product repo).

### 4. Legacy Conceptual Edge Modules (`src/body/`, `src/goals/`, `src/planning/`, `src/reactor/`) — Removed in `v5.0` Phase 1
- **Idea:** Wire the standalone edge-bus, goal-tree, short-horizon planner, and priority-reactor modules (1,125 lines total; 0 internal callers in `src/`, `tests/`, `examples/`, or `bindings/`) into the active runtime, or extract them into a separate experimental crate.
- **Why Parked:** Scored 0/3 on the `POSITIONING.md` 3-Question Admission Gate (`v4.2.0` Phase 3 audit in [`docs/MODULE_AND_FEATURE_AUDIT.md`](./MODULE_AND_FEATURE_AUDIT.md)); retained in `v4.x` strictly for SemVer compatibility.
- **Unfreeze Trigger:** Evaluate removal or extraction in `v5.0.0`, or unfreeze individually only if a real external Track A/Track B workflow requires it.

### 5. `introspect::EntropyWatchdog` Track B Wiring & `reqwest` Feature Consolidation
- **Idea:** Connect `src/introspect/mod.rs` (`EntropyWatchdog`, 69 lines) into `DualBrainRunner` for Shannon-entropy oscillation detection, and fold the standalone `reqwest` Cargo feature (1 `#[cfg]` site) into `async` in `v5.0.0`.
- **Why Parked:** Current `Shan -> NotShan -> ShanAgain` hysteresis + witness early-stop already eliminates observed drift loops in Track B; `reqwest` remains exposed in `v4.x` for SemVer compatibility.
- **Unfreeze Trigger:** Real-world Track B runs exhibit subtle multi-page oscillation loops that existing hysteresis does not catch (or `v5.0.0` feature-matrix cleanup).
