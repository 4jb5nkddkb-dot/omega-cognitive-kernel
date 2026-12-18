# Release Notes — `v4.3.0` (2026-12-17)

Dual-brain computer-use hardening and zero-annotation DPO/SFT training-data flywheel release: eliminates `require_approval` fast-actor loops by escalating consecutive safety blocks to `SlowPlanner`, adds a multi-hop `--expect-text` final-state completion gate across CLI and Control Panel, and ships an Akashic-to-DPO/SFT dataset exporter with one-click browser download.

## Highlights

### Safety-Gate Loop Escalation (`#475`)
- **Escalate consecutive `require_approval` blocks to `NotShan` + `SlowPlanner` (`src/computer_use/runner.rs`, `src/dual_brain.rs`):** When a local `FastActor` repeatedly proposes a blocked destructive target (such as a `/login` link without an HITL approval token), `DualBrainRunner` records an unverified failure observation and logs `blocked(require_approval)` into `recent_steps`. Once `HealthRegime::NotShan` trips, `DualBrainRouter::route_fast_proposal` escalates straight to `SlowPlanner` to route around the obstacle while preserving `apply_slow_plan`'s independent fail-closed HITL gate.
- Covered by new unit test `consecutive_require_approval_escalates_fast_actor_to_slow_planner` (`30/30` `computer_use` tests and `8/8` `dual_brain` tests passing).

### Multi-Hop Final-State Completion Gate (`--expect-text`) (`#475`)
- **Deterministic multi-hop verification (`examples/live_dual_brain_ollama_demo.rs`, `scripts/omega-control-panel.py`, `scripts/control_panel_ui/index.html`):** Added repeatable `--expect-text <substring>` flags (and a comma-separated Control Panel input field) so multi-hop goals (e.g., repository -> Releases -> tag -> expand Assets) do not early-stop at `Witness #1` or macro completion until every expected text signal is present on the live `ScreenAnchor`.

### Akashic `audit.jsonl` -> DPO / SFT Training-Data Flywheel (`#475`, `#476`)
- **Zero-dependency dataset exporter (`scripts/export-dpo-dataset.py`, `scripts/test-dpo-export.py`):** Automatically mines verified `Shan (rejected) -> NotShan/ShanAgain (chosen)` recovery pairs from `.omega-panel/audit.jsonl` into TRL-compatible DPO preference JSONL (`--format dpo`) or SFT trajectories (`--format sft`) for fine-tuning local 1.5B/3B `FastActor` models.
- **One-click Control Panel download (`GET /api/export-dataset?format=dpo|sft`):** Added **下载 DPO 训练集** and **下载 SFT 训练集** buttons directly in the Akashic step-stream panel so operators can download `omega-dpo.jsonl` / `omega-sft.jsonl` from the browser with zero manual `scp`.

## Verification
- Verified on native Oracle Cloud Linux ARM64 (`omega-kernel-linux-aarch64` with `OMEGA_REQUIRE_SHA256=1`): `/sandbox` replay `363x` core speedup, live `github.com` Releases replay `177x` core speedup, and `6` zero-annotation DPO preference pairs exported directly from `114` Akashic steps.
- `python3 scripts/check-release-version.py v4.3.0` and `python3 scripts/test-python-release-workflow.py` passed.
- `python3 scripts/test-control-panel.py` and `python3 scripts/test-dpo-export.py` passed.
