# Omega Cognitive Kernel `v2.4.0` Release Notes

**Release Date:** 2026-12-10  
**Track:** Omega Agent Runtime (`v2.2.0 → v3.0.0`) — Phase 3: Safety Guardrails, HITL Approvals & Bounded Reflection

`v2.4.0` adds the autonomous runtime's immune system: three-tier tool risk classification with least-privilege defaults, Human-in-the-Loop (HITL) suspension and single-use approval recovery, and bounded self-healing reflection with automatic checkpoint rollback.

## Highlights

### 1. Three-Tier Tool Risk Matrix (`#365`)
- **`ToolRiskTier` & `ToolRiskMatrix`**: Classifies outbound MCP tools into `read_only`, `reversible_write`, and `destructive` with deterministic precedence (`server/tool` > `tool` > longest `server/prefix*` > longest `prefix*` > `default_tier`).
- **Least-Privilege Default**: `ToolRiskMatrix::strict_default()` classifies any undeclared tool as `destructive`, preventing unreviewed tools from executing autonomously.
- **Pre-Execution Checkpointing**: `CheckpointHook` / `InMemoryCheckpointHook` automatically seals state before every `reversible_write` tool call (failing closed if no hook is attached).

### 2. HITL Approval Suspension, Recovery & CLI (`#366`)
- **Persistent `ApprovalStore`**: Stores TTL-bounded `ApprovalTicket` records (`pending` / `approved` / `denied` / `expired`) with atomic writes, `fsync` audit logging (`approvals-audit.jsonl`), automatic TTL expiration (`expired_denied`), single-use approval consumption, and optional `HttpApprovalNotifier` webhook alerts.
- **`TaskRunner` Suspend & Resume**: Hitting a `destructive` tool without an active grant suspends the task cleanly into `TaskStatus::WaitingApproval` without invoking the downstream transport; `resume_waiting_task(task_id)` resumes seamlessly after operator approval.
- **Operator CLI**: Added `omega-kernel approvals list | approve <id> | deny <id>` (with `--state-dir`, `--status`, `--actor`, `--note`, and `--json`).

### 3. Bounded Reflection & Automatic Rollback (`#367`)
- **`BoundedReflector` & `ReflectionPolicy`**: Built directly on top of the kernel's `Critic`, `RewardSignal`, `TrialBudget`, and `ReflectionReport` (`src/critic.rs`), capping structured reflection retries at `max_retries` (default `2`).
- **Automatic Checkpoint Rollback**: Extended `CheckpointHook` with `rollback_checkpoint(checkpoint_id, reason)`. When reversible tool failures exhaust `max_retries`, `TaskRunner` automatically triggers rollback, emits a `rolled_back` causal trace span, and safely trips the task.

## Compatibility & Verification
- `no_std`, `thumbv7em`, `wasm32`, Rust `1.89` MSRV, and Python 3.10–3.15 bindings remain fully green with zero breaking changes to prior APIs or CLI flags.
- Next up: **`v3.0.0`** — Linux/Ubuntu hardened `systemd` + Cgroups v2 deployment suite, `omega-kernel top`, and full Python SDK alignment (see [Omega Agent Runtime Roadmap](../../projects/v3.0-agent-runtime/ROADMAP.md)).
