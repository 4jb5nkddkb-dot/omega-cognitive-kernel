# End-to-End `omega-agent fix-repo` Benchmark Harness

`scripts/benchmark-repo-fix.py` evaluates the compiled `omega-agent` binary against real temporary Git repositories over standard OpenAI-compatible HTTP `/v1/chat/completions` endpoints (OpenAI, Ollama, vLLM, DeepSeek, or the built-in deterministic loopback `mock-http` server).

## What It Measures

| Metric | Meaning |
| --- | --- |
| **Pass Rate** | Fraction of tasks where `omega-agent fix-repo` reaches the expected outcome **and** independent `python3 -m unittest` re-verification passes |
| **First-Pass Rate** | Tasks solved cleanly on attempt 1 with `0` rollbacks and `0` replans |
| **Rollbacks / Replans / Schema Repairs** | Real byte-level checkpoint rollbacks, bounded local `PlanPatch` replans, and malformed-JSON schema repair retries |
| **Cold vs. Warm Memory A/B** | Token consumption, rollback count, and replan count comparing an empty `HybridMemoryStore` against a consolidated memory store carrying persisted `NegativeConstraint` lessons |
| **Destructive HITL Gate** | Confirms default `L2BoundedReversible` repairs code & passes tests autonomously, then pauses fail-closed (`paused_for_hitl`) before `git_push` |

## Scenario Matrix

1. `py_off_by_one` — Single-file boundary rounding logic bug (`pagination.py`)
2. `py_syntax_compile_error` — Parse-time `SyntaxError` diagnosis & fix (`parser.py`)
3. `py_multi_file_contract` — Multi-file schema/contract mismatch (`pricing.py` + `checkout.py`)
4. `py_rollback_and_replan` — Broken initial patch triggering real checkpoint rollback, `NegativeConstraint` persistence, HTTP LLM `PlanPatch` replan, independent `Verifier` approval, and passing tests (`rate_limit.py`)
5. `py_cold_vs_warm_memory` — Paired Cold vs. Warm `HybridMemoryStore` + `omega-agent memory-consolidate` A/B test (`invoice.py`)
6. `guard_hitl_destructive_push` — Full bug-fix DAG ending in `Destructive` `git_push`, verifying fail-closed `PausedForHitl` (`math_util.py`)

## Quick Start

### 1. Build `omega-agent`

```bash
cargo build --release --locked -p omega-cognitive-cli --bin omega-agent
```

### 2. Offline Deterministic Regression (`--mode mock-http`)

Exercises the full Rust `OpenAiCompatibleBackend` HTTP transport, JSON schema repair loop, checkpoint rollback, `HybridMemoryStore` persistence/consolidation, and HITL gating with zero external network dependencies:

```bash
python3 scripts/benchmark-repo-fix.py \
  --mode mock-http \
  --json-out /tmp/omega-bench-mock.json \
  --markdown-out /tmp/omega-bench-mock.md \
  --fail-under-pass-rate 1.0
```

### 3. Live Local Ollama Endpoint (`--mode live`)

```bash
python3 scripts/benchmark-repo-fix.py \
  --mode live \
  --base-url http://127.0.0.1:11434/v1 \
  --model qwen2.5-coder:7b \
  --verifier-model qwen2.5-coder:7b \
  --json-out /tmp/omega-bench-ollama.json \
  --markdown-out /tmp/omega-bench-ollama.md
```

### 4. Live OpenAI-Compatible API (`--mode live`)

```bash
export OPENAI_API_KEY="sk-..."
python3 scripts/benchmark-repo-fix.py \
  --mode live \
  --base-url https://api.openai.com/v1 \
  --model gpt-4o-mini \
  --input-cost-micros-per-1k 150 \
  --output-cost-micros-per-1k 600 \
  --json-out /tmp/omega-bench-openai.json \
  --markdown-out /tmp/omega-bench-openai.md
```

## Direct CLI Usage: Zero-Boilerplate `--goal` Mode & HITL `resume`

Both `omega-agent` and `omega-kernel agent` support fixing a Git repository directly from a natural-language `--goal` without hand-writing a `plan.json` file:

```bash
# 1. Auto-scan repo, reproduce failing test, synthesize PlanGraph, fix, rollback/replan,
#    and pause fail-closed before destructive `git_push` (default L2BoundedReversible):
omega-agent fix-repo \
  --repo /path/to/git/repo \
  --goal "Fix off-by-one pagination rounding in pagination.py" \
  --test-cmd "python3 -B -m unittest test_pagination.py" \
  --include-git-push \
  --state .omega-runtime/plan_state.json \
  --memory .omega-runtime/hybrid_memory.json \
  --llm-base-url http://127.0.0.1:11434/v1 \
  --llm-model qwen2.5-coder:7b

# 2. Inspect paused DAG state:
omega-agent top --state .omega-runtime/plan_state.json --repo /path/to/git/repo

# 3. Approve (or deny) the paused HITL node:
omega-agent resume --repo /path/to/git/repo --state .omega-runtime/plan_state.json --approve-node git_push
# or:
omega-agent resume --state .omega-runtime/plan_state.json --deny-node git_push --reason "hold release"
```

Pre-authored `--plan <plan.json>` workflows remain 100% supported as well:

```bash
omega-agent fix-repo \
  --repo /path/to/git/repo \
  --plan /path/to/plan.json \
  --state .omega-runtime/plan_state.json \
  --memory .omega-runtime/hybrid_memory.json \
  --llm-base-url http://127.0.0.1:11434/v1 \
  --llm-model qwen2.5-coder:7b
```

> **Transport security**: `OpenAiCompatibleBackend` enforces `https://` for non-loopback hosts by default and disables HTTP redirects (`max_redirects(0)`). Plaintext `http://` is allowed automatically for `localhost` / `127.0.0.1` / `[::1]` (e.g., local Ollama) and requires explicit `--allow-insecure-http` for remote plaintext hosts.
