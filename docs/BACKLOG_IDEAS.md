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
