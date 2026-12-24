# Progress

## Milestone progress (as of 2026-12-24)

| Milestone | Status | Scope & Notes |
| --- | --- | --- |
| `v0.10.0`–`v0.17.0` | Published | Pluggable storage, `Kernel` encapsulation, `UtcTimestamp`/`BTreeMap`, `missing_docs` + doctests, PEP 561 stubs, Prometheus metrics, `thumbv7em`/`wasm32` gates, `cargo-deny`, and Adaptive Kernel Protocol v1 (`Stable v1`). |
| `v1.8.2`–`v1.8.3` | Published | Production hardening track (`PH-000`–`PH-051`), HA leader fencing/CAS, dual `MIT OR Apache-2.0` licensing, and packaging parity. |
| `v2.0.0`–`v2.1.0` | Published | **Omega MCP Guard** (`mcp-serve`, `mcp-proxy`, policy versioning, multi-tenant audit, auth/HA, `mcp-view`) and **Omega Gatekeeper** (`v2.1.0`). |
| `v3.0.0`–`v3.2.1` | Published | **Omega Agent Runtime**: hardened `systemd` + Cgroups v2 suite, `omega-kernel top`, Python `RuntimeController`, autonomous daemon closed loop, `SelfModel` & `PositiveCharter`, and 7×24 runtime hardening (`PH-052`–`PH-056`). |
| `v4.0.0`–`v4.5.0` | Published | **Dual-Brain Computer Use, Adoption & Docker Sandbox Fleet**: Fast/Slow dual-brain escalation, Alaya macro distillation, `/sandbox` control panel, ARM64 prebuilt binaries, and hard-isolated Docker engineering sandboxes. |
| `v5.0.0`–`v5.0.5` | Published | **Subtraction & Contract Freeze**: removed unwired orphan modules (`body/`, `goals/`, `planning/`, `reactor/`), froze `V5ContractManifest`, upgraded to `Vault v3` KDF + monotonic lease clocks, migrated `chrono` → `jiff`, and completed multi-round security hardening. |
| `v6.0.0` (`#534`–`#544`) | Published | **Bounded Autonomous Agent Workspace**: 4-crate Cargo workspace (`omega-cognitive-core`, `omega-cognitive-agent`, `omega-cognitive-cli` shipping `omega-agent`, `omega-cognitive-kernel`), default `L2BoundedReversible` + signed `AutonomyLease`, `PlanGraph`/`PlanExecutor`/`GitRepoHandler`, `ReasoningRouter`, multimodal `WorldState`, `HybridMemoryStore`/Alaya v6 `ParameterizedSkill`, `ToolRegistry`/`SkillSynthesizer`, HTTP+SSE `CollabServer`, Python `AgentRuntimeV6`, 22 P0/P1 audit fixes, and 3-channel release (GitHub Releases, crates.io, PyPI). |

## Next steps

1. **Documentation & adoption polish:** Keep workspace crate docs, PyPI README, and quickstart guides aligned with `v6.0.0` across all distribution channels.
2. **Real-world `Track C` benchmarks:** Expand live LLM/Ollama autonomous repository bug-fixing benchmarks and maintain all CI gates (`std`, `no_std`, `wasm32`, `gui`, SQLite, `cargo-deny`, MSRV `1.89`, CPython `3.10`–`3.15`).
