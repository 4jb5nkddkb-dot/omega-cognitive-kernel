# Product narrative (Omega Cognitive Kernel)

## One-liner

**Training-free, auditable online strategy adaptation** — inject observe/act adapters, patch bounded `RuleEffect` policies, checkpoint and roll back.

## Who it is for

- Teams that need **runtime policy adaptation** without retraining weights
- Systems that must **audit** why the policy changed and **undo** bad patches
- Integrators who already have sensors / files / HTTP status and want a small closed loop

## What ships in this source tree (`v6.0.0`)

| Capability | Surface |
|------------|---------|
| Workspace Core (`no_std + alloc`) | `omega-cognitive-core` (`lib: omega_core`): frozen `V6ContractManifest`, `AutonomyLevel` (`L0`–`L4`, default `L2BoundedReversible`), `EntropyWatchdog`, `TokenBook`, constant-time crypto |
| Bounded Autonomous Agent Engine | `omega-cognitive-agent` (`lib: omega_agent`): `AutonomyPolicy` + HMAC-signed `AutonomyLease`, durable `PlanGraph` DAG + `PlanFileStore` + `PlanExecutor`, tiered `ReasoningRouter` (`Fast`/`Planner`/`Verifier`), multimodal `WorldState` / `StateDelta`, `HybridMemoryStore` (BM25 + dense vector RRF) + Alaya v6 `ParameterizedSkill`, `ToolRegistry` / `ToolPipeline` / `SkillSynthesizer`, authenticated HTTP+SSE `CollabServer`, and `GitRepoHandler` |
| Standalone Agent CLI | `omega-cognitive-cli` (`bin: omega-agent`): `contract`, `autonomy-check`, `plan-validate`, `fix-repo`, `world-inspect`, `memory-consolidate`, `top`, `collab-serve` |
| Kernel & Gatekeeper Facade | `omega-cognitive-kernel` (`bin: omega-kernel`, `omega-audit-panel`, optional `omega-dashboard`): `Kernel`, `AdaptiveGuard` / `ScopedAdaptiveGuard`, `AttributionTracker`, `DurableAdaptiveSession` (Adaptive Protocol v1, schema `v7`), MCP `mcp-serve` / `mcp-proxy` / `mcp-view`, daemon runtime, and Dual-Brain runner |
| Safety switches & Persistence | `self_modify_enabled` (default **false**), `set_l2_enabled` (default **true**), `L2BoundedReversible` default autonomy with fail-closed HITL `Destructive` wall, `Vault v3`, `FileStateStore` / `MemoryStateStore` / `SqliteStateStore`, Akashic hash-chained audit logs, and checkpoint/rollback |
| Python bindings (`3.10–3.15`) | `omega_cognitive_kernel_python` (PyPI `omega-cognitive-kernel` with PEP 561 `.pyi` stubs): `AgentRuntimeV6`, `v6_contract_manifest()`, `AdaptiveGuard`, `ScopedAdaptiveGuard`, `AttributionTracker`, `RuntimeController`, `DualBrainController`, `Kernel`, `ClosedLoopSession`, `AdaptiveSession`, `AuditLog`, `CheckpointStore` |
| Evidence | Audit log, checkpoints, `v4.4.0` dual-brain & 7-mode closed-loop benchmarks, `v6.0` P0/P1 adversarial hardening regression suites |

**Distribution:**
- **crates.io (Rust):** [`omega-cognitive-kernel`](https://crates.io/crates/omega-cognitive-kernel), [`omega-cognitive-core`](https://crates.io/crates/omega-cognitive-core), [`omega-cognitive-agent`](https://crates.io/crates/omega-cognitive-agent), [`omega-cognitive-cli`](https://crates.io/crates/omega-cognitive-cli)
- **PyPI (Python):** [`omega-cognitive-kernel`](https://pypi.org/project/omega-cognitive-kernel/)
- **GitHub Releases:** prebuilt binaries (`linux-x86_64`, `linux-aarch64`, `macos-arm64`) with SHA-256 checksums. This source tree is `6.0.0`.

## Current productizable assets

| Asset | Repo / Status | Notes |
|-------|---------------|-------|
| Rust workspace + CLIs + Dashboard + Python SDK | `omega-cognitive-kernel` (public, crates.io + PyPI + GitHub Releases, `v6.0.0`) | Primary open-core surface (`omega-agent`, `omega-kernel`, optional `omega-dashboard`). |
| Python reference implementation | `omega-core-grok` (private) | Historical reference prototypes. |
| Supporting crates | `file-seal`, `tat-tvam-asi` | Niche utilities; not core monetization path. |

## Demo story (sellable)

- **Autonomous repo-fix & bounded agent CLI (`v6.0`):** `omega-agent contract`, `omega-agent world-inspect`, `omega-agent top`, `omega-agent collab-serve`
- **3-minute MCP Gatekeeper & Dual-Brain Control Panel:** [`THREE_MINUTE_QUICKSTART.md`](./THREE_MINUTE_QUICKSTART.md) (`omega-kernel mcp-proxy`, `omega-kernel panel --open --sandbox`)
- **Drop-inbox loop & Dashboard operator UI:**

```bash
cargo run --example drop_inbox_loop
cargo run --release --features gui --bin omega-dashboard
```

## Monetization & licensing posture (honest)

**Open-core (current and recommended path)**

- Core workspace (`omega-cognitive-core`, `omega-cognitive-agent`, `omega-cognitive-cli`, `omega-cognitive-kernel`, Python bindings, dashboard): dual-licensed **`MIT OR Apache-2.0`** (with explicit patent grant under Apache-2.0), public, low-friction integration
- Historical releases through `v1.8.1` remain MIT (irreversible)
- Brand / trademark protection via [NOTICE](../NOTICE): the code is free to use; the "Omega" name and commercial positioning are not automatically granted

**Intended commercial layer (future, separate terms)**

- Hosted multi-tenant audit store / control plane
- Managed policy packs and industry strategy packs
- Enterprise approval workflows, compliance reporting
- Support / SLA

These capabilities are deliberately **not** in the public core so they can later be offered under commercial or source-available terms without breaking existing permissive-license users.

**Not claimed**

- Not an IDE or heavy chat app (protocol-first collaboration surface), not AGI, not a replacement for RL training stacks
- L2 fixed-point language is **heuristic**

## IP hygiene (ongoing)

1. **NOTICE** file present — distinguishes code license from trademark and commercial rights
2. Core stays permissively dual-licensed (`MIT OR Apache-2.0`) while adoption is the priority
3. Before accepting non-trivial external contributions that touch the core, evaluate a CLA if future commercial exceptions are needed

## Next product steps (prioritized)

1. **Real-world adoption & benchmarks** — expand live LLM/Ollama benchmarks on the `v6.0` autonomous repository bug-fixing track and MCP Gatekeeper track.
2. **Adoption path** — keep the `v6.x` source line, workspace crates, and Python `AgentRuntimeV6` guides synchronized across crates.io, PyPI, and GitHub Releases (`INTEGRATING.md`, `PYTHON_README.md`, examples).
3. **Keep the open-core boundary clear** — new monetizable hosted/enterprise multi-tenant surface stays outside the default public core.

See also [PRODUCTIZATION_NOTES.md](./archive/PRODUCTIZATION_NOTES.md) for the historical 2026-11-14 screening details.
