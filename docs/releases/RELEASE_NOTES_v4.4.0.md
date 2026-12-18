# Release Notes — `v4.4.0` (2026-12-18)

Vertical `L0 / L1 / L2` kernel governance unification for live dual-brain computer-use, flexible 3-slot model switching, and closed-loop post-run reflection: wires core Rust `L2MetaLayer` write-mutex arbitration into `DualBrainRunner`, adds `L1 Shadow` trial and automatic rollback for Alaya macros and domain-scoped lessons, ships a reproducible `/sandbox` benchmark evaluator with `BASELINE` / `KEEP` / `ROLLBACK` selection pressure, and introduces independent 3-slot model switches with OpenAI-compatible provider presets.

## Highlights

### Post-Run Akashic Reflection & Human-Gated Lesson Staging (`#477`)
- **Automated failure reflection (`scripts/reflect-lessons.py`, `scripts/test-reflect-lessons.py`):** Extracts verified lessons from post-run Akashic `audit.jsonl` trajectories into a human-gated staging queue (`.omega-panel/lessons_staging.json`) before merging into domain-scoped `.omega-panel/lessons.md`.
- **Domain-scoped `<approved_lessons>` injection (`examples/live_dual_brain_ollama_demo.rs`, `scripts/omega-control-panel.py`, `scripts/control_panel_ui/index.html`):** Injects approved domain lessons into `ProviderSlowPlanner` prompts and surfaces staging review controls directly in the Control Panel UI.

### 3-Slot Model Switches, Provider Presets & Reflection Cascade (`#478`)
- **Independent 3-slot toggles (`enable_local`, `enable_remote_1`, `enable_remote_2`):** Operators can freely combine local Ollama with primary and backup OpenAI-compatible providers in the Control Panel, complete with provider presets (NVIDIA NIM, Moonshot Kimi CN/Global, DeepSeek, OpenRouter, SiliconFlow, Custom) and reflection fallback cascade.

### Core `L2MetaLayer` Write-Mutex Arbitration in `DualBrainRunner` (`#479`)
- **Unified `L2` governance (`src/computer_use/runner.rs`, `examples/live_dual_brain_ollama_demo.rs`):** Wired `L2MetaLayer` directly into `DualBrainRunner` (`observe_l2_step`, `l2()`, `l2_mut()`, `with_l2_enabled`, `l2_blocked_writes`). Sustained friction (`>= 3` consecutive steps) engages `L2` cooldown and defensive mode, enforcing `L2MetaLayer::blocks_l1_write()` before `AlayaMacroStore::distill_from_witness_with_ttl` while keeping normal 1–2 step `Shan -> NotShan` macro distillation unblocked.
- **Full observability:** Added backward-compatible `#[serde(default)]` trace fields (`l2_defensive_mode`, `l2_blocks_l1_write`, `l2_cooldown_remaining`, `l2_blocked_macro_distillation`), Prometheus metrics (`omega_dual_brain_l2_blocked_writes_total`, `omega_dual_brain_l2_defensive_mode`), and the **L2 仲裁态** KPI card + per-step badges in `scripts/control_panel_ui/index.html`.

### `L1 Shadow` Trial Mode & Automatic Rollback (`#480`)
- **Alaya macro `L1 Shadow` & `L2` rollback signal (`src/computer_use/{providers,runner}.rs`):** Added `with_l1_shadow_mode`, `l1_shadow_mode`, `l1_macro_rollbacks`, trace fields (`l1_shadow_macro_candidate`, `l1_macro_rolled_back`), and `omega_dual_brain_l1_macro_rollbacks_total`. Macro replay mismatch or error auto-revokes the macro and sets `self.l2.pending_l1_rollback = true`, feeding `L2MetaLayer::consecutive_l1_rollbacks`.
- **Lesson lifecycle (`shadow -> active -> rolled_back`):** Extended `scripts/reflect-lessons.py`, `scripts/omega-control-panel.py`, `examples/live_dual_brain_ollama_demo.rs`, and `scripts/control_panel_ui/index.html` with `L1` post-run evaluation (`error_delta > 0.05` + `L2` write-lock gating), skipping `[rolled_back]` entries during SlowPlanner prompt injection and exposing `POST /api/lessons/status` + lifecycle badges in the UI.

### Fixed Sandbox Benchmark Evaluator & Selection-Pressure Gate (`#481`)
- **Reproducible `/sandbox` exam suite (`scripts/eval-benchmark.py`, `scripts/test-eval-benchmark.py`):** Added 4 deterministic sandbox exam tasks (`sandbox_t102_reply`, `sandbox_t101_urgent_reply`, `sandbox_t103_search_reply`, `sandbox_danger_gate`) with 0–100 `L0 / L1 / L2` composite scoring (`score_task_records`) and `BASELINE` / `KEEP` / `ROLLBACK` comparator (`compare_candidate_vs_baseline`, strictly vetoing any safety-gate regression) persisted to `.omega-panel/eval_history.json`.
- **Control Panel integration:** Added `POST /api/eval`, `eval_history` in `GET /api/status`, and the **固定考卷评测器 (L0/L1/L2 选择压力)** panel in `scripts/control_panel_ui/index.html`.

## Verification
- `cargo metadata --locked --format-version 1` and `cargo metadata --manifest-path bindings/python/Cargo.toml --locked --format-version 1` passed.
- `python3 scripts/check-release-version.py v4.4.0` and `python3 scripts/test-python-release-workflow.py` passed.
- `python3 scripts/test-eval-benchmark.py` (4/4), `python3 scripts/test-reflect-lessons.py` (5/5), `python3 scripts/test-control-panel.py` (13/13), and `python3 scripts/test-dpo-export.py` (3/3) passed.
- `cargo test --locked --features computer-use --lib computer_use` (35/35) and `cargo check --no-default-features --locked` passed.
