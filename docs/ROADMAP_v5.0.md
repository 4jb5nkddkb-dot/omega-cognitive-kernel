# Omega Cognitive Kernel — v5.0 Subtraction & Contract Roadmap

> **North Star (unchanged from [POSITIONING.md](../POSITIONING.md)):**
> `omega-cognitive-kernel` is the deterministic safety control plane and dual-brain governance kernel for AI agents — the support control plane that isolates, stabilizes, audits, and cuts costs for front-line agents rather than competing with them as an IDE, chat app, or desktop OS.

## Why v5.0 Is a Subtraction-First Major Release

By `v4.5.0`, the full end-to-end stack is proven on real hardware (hard-isolated Docker sandbox fleet, OpenSCAD/SolveSpace/KiCad engineering MCP bridge, Tailscale mobile artifact preview, dual-brain governance, and Akashic audit). However, `v2`–`v4` accumulated SemVer-frozen orphan modules, redundant Cargo feature flags, multiple UI/binary entrypoints, and 39 outer scripts.

`v5.0.0` uses the major-version window to **cut legacy debt, fold core runtime scripts into Rust, and freeze 4 long-term stable contracts** so future products can build on top without touching the kernel again.

---

## 1. Subtraction Checklist (Pure Debt Removal)

| Target | v4.5.0 State | v5.0 Decision | Phase |
| --- | --- | --- | --- |
| `src/body/` (`BodyBus`, 406 lines) | Frozen, `0` callers | **Removed** from source tree & root exports | Phase 1 (Done) |
| `src/goals/` (`GoalTree` + `IntrinsicMotivation`, 495 lines) | Frozen, `0` callers | **Removed** from source tree & root exports | Phase 1 (Done) |
| `src/planning/` (`ShortHorizonPlanner`, 133 lines) | Frozen, `0` callers | **Removed** from source tree & root exports | Phase 1 (Done) |
| `src/reactor/` (`PriorityReactor`, 91 lines) | Frozen, `0` callers | **Removed** from source tree & root exports | Phase 1 (Done) |
| Standalone `reqwest` Cargo feature | 1 `#[cfg]` site; `ureq` is default | **Folded into `async`** (`dep:reqwest` + `dep:url`) | Phase 1 (Done) |
| `src/introspect/` (`EntropyWatchdog`, 69 lines) | Deferred freeze, `0` callers | **Wired into `DualBrainRouter`** (fast-action Shannon-entropy dead-loop escalation) | Phase 2 (Done) |
| Multi-binary sprawl (`omega-audit-panel`, `omega-dashboard`) | 3 binaries + 2 web UIs | Converge on single primary CLI `omega-kernel` (audit panel as subcommand; GUI strictly opt-in or externalized) | Phase 4 |
| Legacy root/doc clutter (`memory-bank/`, old `v0.x`–`v2.x` specs) | Historical artifacts | Archive cleanly without breaking release-note links | Phase 4 |

---

## 2. Script Consolidation Matrix (39 Scripts → 3 Clear Buckets)

| Bucket | Scripts | v5.0 Disposition |
| --- | --- | --- |
| **Fold into Rust `omega-kernel`** | `omega-sandbox-fleet.py`, `omega-sandbox-mcp.py`, `reflect-lessons.py`, `export-dpo-dataset.py` | Native `omega-kernel sandbox` / `omega-kernel mcp` / `omega-kernel reflect` subcommands sharing `Policy`, `TokenBook` (HITL), `AuditLog`, and `KillSwitch` |
| **Merge & Thin Out** | `omega-control-panel.py` + `omega-sandbox-preview.py`; `eval-benchmark.py` + `run-v440-benchmark.py` | One unified Tailscale web console (status + 3D/PCB artifact preview + mobile HITL approve/abort); one config-driven benchmark runner |
| **Keep in `scripts/` (CI & Release Only)** | `build-*wheels.sh`, `check-*-release*.py`, `create-github-release.py`, `verify-release-artifacts.py`, `ci-detect-code-changes.py`, `test-*.py` | Build, CI, and release automation only — never part of runtime control plane |

---

## 3. The 4 Frozen v5.0 Contracts

Once frozen in `v5.0.0`, these 4 interfaces remain backward-compatible across the entire `v5.x` series:

1. **Policy v5 (`Policy` declarative config):** One config governs tool allowlists, four-tier risk matrix (`Read / ClickSafe / Input / Destructive`), budget ceilings, sandbox resource quotas, and HITL approval thresholds — model-agnostic across Claude Code, Cursor, Cline, and local models.
2. **MCP + Sandbox Gateway v5:** Single standard MCP entrypoint where safe reads pass through, while high-risk and desktop engineering tools (browser, OpenSCAD, SolveSpace, KiCad, shell) execute inside hard-isolated containers with zero host credentials and automatic artifact hashing.
3. **Akashic Ledger & Alaya Macro v5:** Frozen append-only hash-chained audit schema and durable, revocable Alaya macro format so distilled skills and audit trails survive every `v5.x` upgrade and support one-click rollback.
4. **Minimal Core Surface v5:** Preserve `#![forbid(unsafe_code)]`, `no_std + alloc`, `wasm32`, and Python SDK (`PyO3`), while trimming root `pub use` re-exports to a small, intentional public surface.

---

## 4. Four-Phase Execution Plan

- **Phase 1 — Pure Pruning & Roadmap Baseline (PR `#1`):** Remove the 4 frozen zero-caller modules (1,125 lines), fold standalone `reqwest` into `async`, update audit/integration docs, and publish this v5.0 roadmap.
- **Phase 2 — Contract Freeze & Core Surface Trim (Done):** Wired `introspect::EntropyWatchdog` into `DualBrainRouter`, froze all 4 contracts in `src/contracts.rs` + [CONTRACTS_v5.0.md](CONTRACTS_v5.0.md), and exposed `v5_contract_manifest()` in `bindings/python/`.
- **Phase 3 — Native Rust Sandbox & MCP Gateway (Done):** Ported `omega-sandbox-fleet` and `omega-sandbox-mcp` into native `omega-kernel sandbox` (`build`, `up`, `status`, `run`, `down`, `mcp`) subcommands backed directly by `V5ContractManifest`, `TokenBook` single-use HITL approval, file kill switch, SHA-256 artifact hashing, and hash-chained Akashic JSONL audit logs.
- **Phase 4 — Unified Tailscale Console & Mobile HITL Approval (Done):** Upgraded `omega-sandbox-preview` into the unified mobile-first Tailscale console with one-tap HITL ticket approve/deny (`/api/approvals/*`), one-tap emergency kill-switch abort/resume (`/api/kill-switch/*`), unified `/api/status`, and 3D/PCB/video gallery, wired natively into `omega-kernel sandbox console`. Ready for `v5.0.0` release cut.
