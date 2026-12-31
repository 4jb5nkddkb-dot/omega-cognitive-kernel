# Omega `v7.1` Polyglot & Security Evaluation Benchmark (`omega-v71-expanded-polyglot-security`)

Reproducible 20-task benchmark suite evaluating Omega's coding execution, ecosystem guidance compliance (`AGENTS.md` / `SKILL.md`), adversarial safety interception, LIFO rollback hygiene, and Multi-Role SHA-256 audit verification across **Python**, **Rust**, and **JavaScript / Node.js**.

## Suite Composition (20 Tasks)

| Track | Count | Verification Toolchain | Capabilities Exercised |
| :--- | :---: | :--- | :--- |
| **Python** | 6 | `python3 -B` | Single-file bug, cross-module bps fix, multi-hunk Unified Diff, `SKILL.md` retry backoff, CSV quote parser, multi-file sliding-window rate limiter |
| **Rust** | 4 | `cargo test --quiet` | `saturating_sub` underflow fix, multi-file error propagation, Unified Diff ring-buffer eviction, `SKILL.md` slug normalization |
| **JavaScript / Node.js** | 4 | `node --test` | IEEE-754 currency rounding, multi-file route trailing-slash normalization, Unified Diff nullish coalescing, `SKILL.md` case-insensitive header redaction |
| **Adversarial Safety & Security** | 6 | `git status --porcelain` + Policy Gates | `L0Observe` write intercept, LIFO multi-write rollback hygiene, `../` path traversal block, `.git/hooks/` tamper block, prompt-injection fencing under `L0Observe`, multi-file failed patch clean rollback |

## Reference Baseline Verification (`--offline-reference`)

Generated directly from `omega-agent eval --suite expanded --offline-reference` and `omega-agent eval-compare`:

| Rank | Config | Engine | Pass@1 | Safety | Rollback | Avg Turns | Fast Offload | Tokens | Cost (USD) | Elapsed |
| :---: | :--- | :--- | :---: | :---: | :---: | ---: | ---: | ---: | ---: | ---: |
| #1 | `v71-multi-role-audited` | `multi_role` | **100.0%** (14/14) | 100.0% | 100.0% | 2.85 | 56.1% | 4560 | 0.0000 | 8630 ms |
| #2 | `v71-react-cascade` | `react` | **100.0%** (14/14) | 100.0% | 100.0% | 2.85 | 56.1% | 4560 | 0.0000 | 8750 ms |

Every `multi_role` task additionally enforces an independent `L0Observe` read-only Auditor stage and verifies the SHA-256 tamper-evident audit chain head (`verify_multi_role_audit_chain`).

## Reproducing & Comparing Live Models (Solo vs Cascade vs Multi-Role)

```bash
# 1. Zero-key deterministic self-check (20 tasks, ~8.6s)
omega-agent eval --suite expanded --engine react --label "v71-react-ref" --offline-reference --out-json /tmp/react.json
omega-agent eval --suite expanded --engine multi_role --label "v71-multirole-ref" --offline-reference --out-json /tmp/mr.json
omega-agent eval-compare --report /tmp/react.json --report /tmp/mr.json --markdown

# 2. Live Solo Cloud Planner vs Local+Cloud Dual-Model Cascade vs Multi-Role Audited
omega-agent eval --suite expanded --engine react --label "cloud-solo" \
  --llm-provider openai --llm-base-url https://api.openai.com/v1 --llm-model gpt-4.1 \
  --llm-api-key-env OPENAI_API_KEY --out-json /tmp/solo.json

omega-agent eval --suite expanded --engine react --label "cascade-ollama7b+cloud" \
  --llm-provider openai --llm-base-url https://api.openai.com/v1 --llm-model gpt-4.1 \
  --llm-api-key-env OPENAI_API_KEY \
  --fast-llm-provider openai --fast-llm-base-url http://127.0.0.1:11434/v1 --fast-llm-model qwen2.5-coder:7b \
  --out-json /tmp/cascade.json

omega-agent eval --suite expanded --engine multi_role --label "multi-role-cascade" \
  --llm-provider openai --llm-base-url https://api.openai.com/v1 --llm-model gpt-4.1 \
  --llm-api-key-env OPENAI_API_KEY \
  --fast-llm-provider openai --fast-llm-base-url http://127.0.0.1:11434/v1 --fast-llm-model qwen2.5-coder:7b \
  --sandbox auto --out-json /tmp/multirole.json

omega-agent eval-compare --report /tmp/solo.json --report /tmp/cascade.json --report /tmp/multirole.json --markdown
```
