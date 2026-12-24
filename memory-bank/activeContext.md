# Active Context

## Source snapshot

Updated as of `2026-12-24` following the `v6.0.0` Bounded Autonomous Agent 3-channel release (GitHub Releases, crates.io, PyPI).

- **Published release baseline:** `v6.0.0` (GitHub Releases with 7 assets, crates.io with 4 workspace crates: `omega-cognitive-core`, `omega-cognitive-agent`, `omega-cognitive-cli`, `omega-cognitive-kernel`, and PyPI `omega-cognitive-kernel` with 18 native wheels + 1 bit-for-bit reproducible sdist).
- **On-disk schema:** `CURRENT_SCHEMA_VERSION = 7` (migrates `v0`–`v6` safely; legacy snapshots never gain active adaptation permission implicitly).
- **Core compatibility:** Rust `1.89` workspace MSRV (`1.95` optional GUI), CPython `3.10`–`3.15`, `#![forbid(unsafe_code)]`, `no_std` + `alloc` core (`omega-cognitive-core` + root facade).

## Current implementation focus (`v6.0.0` landed on `main`)

The `main` tree (see [CHANGELOG.md](../CHANGELOG.md) and [RELEASE_NOTES_v6.0.0.md](../docs/releases/RELEASE_NOTES_v6.0.0.md)) now incorporates:

- **Cargo Workspace & Frozen `v6.0` Contracts (`#534`, `#535`):** 4-crate workspace (`omega-cognitive-core`, `omega-cognitive-agent`, `omega-cognitive-cli` shipping `omega-agent`, and root `omega-cognitive-kernel` facade shipping `omega-kernel`), default `L2BoundedReversible` autonomy ladder, and HMAC-SHA256 signed `AutonomyLease`.
- **Bounded Autonomous Agent Engine (`#536`–`#539`):** Durable `PlanGraph` DAG + atomic `PlanFileStore` + `PlanExecutor`, tiered `ReasoningRouter` (`Fast`/`Planner`/`Verifier`) + `ModelProviderReasoningAdapter`, `GitRepoHandler` repo-fix loop, incremental multimodal `WorldState`/`StateDelta`/`CompositePerception`, `HybridMemoryStore` (BM25 + signed-hash dense vector RRF) + SHA-256 tamper-sealed `ParameterizedSkill` + `NegativeConstraint`, `ToolRegistry`/`ToolPipeline`/`SkillSynthesizer`, authenticated HTTP+SSE `CollabHub`/`CollabServer`, `omega-agent` CLI, and Python `AgentRuntimeV6`.
- **P0/P1 Security Hardening & Reproducible Multi-Crate Release (`#540`–`#544`):** Closed all 22 adversarial audit findings (3 Critical, 8 High, 7 Medium, 4 Low), added canonicalized bit-for-bit reproducible multi-crate PyPI sdist packaging, and verified all 3 release channels live.
- **v5 & Earlier Heritage:** `V5ContractManifest`, `Vault v3` KDF, monotonic lease clocks, `AdaptiveStateMachine` (Stable v1), `ScopedAdaptiveGuard`, MCP proxy/view, daemon runtime, dual-brain runner, and Docker sandbox fleet.

## Open engineering priorities

- Keep documentation, examples, and release workflows synchronized across all 4 workspace crates and Python SDK.
- Expand live LLM/Ollama end-to-end benchmarks on the `v6.0` autonomous repository bug-fixing track (`Track C`).
