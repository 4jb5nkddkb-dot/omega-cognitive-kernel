# Multi-Language Real Bugfix Benchmark (`v6.8.0`)

`scripts/benchmark-multilang-repo-fix.py` evaluates the real compiled `omega-agent fix-repo --goal` binary end-to-end across **three real language ecosystems** (**Python**, **Rust**, and **JavaScript / Node.js**) with zero hand-crafted `plan.json` files.

## Scenarios Covered (6 Tasks / 7 Runs)

| Task ID | Language | Test Runner | What It Verifies |
|---|---|---|---|
| `py_multi_module_invoice` | Python | `python3 -B -m unittest` | 2-file package bugfix (`invoice/tax.py` + `invoice/summary.py`), isolated `--branch auto`, scoped `--commit-message`, and `--pr-summary-out` Markdown generation. |
| `py_rollback_and_warm_memory` | Python | `python3 -B -m unittest` | **Cold vs. Warm `HybridMemoryStore` A/B**: Cold run applies an incomplete patch, rolls back via exact checkpoint, persists a `NegativeConstraint`, and self-heals via Verifier-gated replan; Warm run avoids the mistake on attempt 1 (`0` rollbacks, `0` replans, >50% token savings). |
| `rust_multi_module_ledger` | Rust | `cargo test --quiet` | 2-module Cargo crate fix (`src/money.rs` + `src/ledger.rs`), real Rust compilation & integration tests, isolated branch, scoped commit, and PR summary. |
| `rust_rollback_replan_parser` | Rust | `cargo test --quiet` | Real Rust rollback + Verifier-gated `PlanPatch` replan when initial Cargo patch fails tests. |
| `js_multi_module_router` | JavaScript | `node --test` | 2-module ESM Node.js fix (`src/normalize.mjs` + `src/router.mjs`), isolated branch, scoped commit, and PR summary. |
| `js_hitl_push_guard` | JavaScript | `node --test` | Fixes & verifies `src/backoff.mjs` autonomously under default `L2BoundedReversible`, then pauses fail-closed (`paused_for_hitl`) before `Destructive` `git_push`. |

## Quick Start

### 1. Deterministic CI / Offline Regression (`--mode mock-http`)

```bash
cargo build --locked -p omega-cognitive-cli --bin omega-agent
python3 scripts/benchmark-multilang-repo-fix.py \
  --mode mock-http \
  --json-out reports/multilang-bench.json \
  --markdown-out reports/multilang-bench.md \
  --fail-under-pass-rate 1.0
```

Run the full regression test suite (including live Linux Bubblewrap execution when `bwrap` is available):

```bash
python3 scripts/test-benchmark-multilang.py -v
```

### 2. Evaluate a Real LLM Model (`--mode live`)

Benchmark any OpenAI-compatible, Ollama, Anthropic, or Gemini endpoint against the exact same multi-language repositories:

```bash
# Example: Local Ollama
python3 scripts/benchmark-multilang-repo-fix.py \
  --mode live \
  --provider openai \
  --base-url http://127.0.0.1:11434/v1 \
  --model qwen2.5-coder:7b \
  --json-out reports/multilang-live-ollama.json \
  --markdown-out reports/multilang-live-ollama.md

# Example: Run Python tasks inside Linux Bubblewrap hard sandbox
python3 scripts/benchmark-multilang-repo-fix.py \
  --mode mock-http \
  --languages python \
  --sandbox bwrap \
  --fail-under-pass-rate 1.0
```

## Output Schema (`omega.multilang_benchmark.v1`)

The JSON report records:
- Top-level `pass_rate`, `passed_tasks`, `total_tasks`, `total_rollbacks`, `total_replans`, `total_tokens`, `total_cost_micros`, `median_elapsed_ms`, `sandbox_mode`
- Per-language breakdown (`by_language.{python,rust,javascript}`)
- `cold_vs_warm_memory` A/B metrics (`token_savings_pct`, `constraints_persisted`, rollback/replan reduction)
- Per-task verification booleans (`final_tests_passed`, `branch_isolated`, `commit_created`, `pr_summary_written`)
