# crates.io — Omega Cognitive Kernel

**Published workspace crates (`v6.0.0`):**

| Crate (`crates.io`) | Library / Binary | Role |
|---|---|---|
| [`omega-cognitive-core`](https://crates.io/crates/omega-cognitive-core) | lib `omega_core` | Portable `no_std + alloc` / WASM safety, contracts (`V6ContractManifest`, `AutonomyLevel`), crypto (`TokenBook`), and anti-drift core |
| [`omega-cognitive-agent`](https://crates.io/crates/omega-cognitive-agent) | lib `omega_agent` | `std` Bounded Autonomous Agent engine (`PlanGraph`, `AutonomyPolicy`/`AutonomyLease`, `ReasoningRouter`, `WorldState`, `HybridMemoryStore`, `ToolRegistry`/`SkillSynthesizer`, `CollabHub`) |
| [`omega-cognitive-cli`](https://crates.io/crates/omega-cognitive-cli) | lib `omega_cli`, bin `omega-agent` | Standalone `v6.0` agent CLI (`contract`, `autonomy-check`, `plan-validate`, `fix-repo`, `world-inspect`, `memory-consolidate`, `top`, `collab-serve`) |
| [`omega-cognitive-kernel`](https://crates.io/crates/omega-cognitive-kernel) | lib `omega_cognitive_kernel`, bins `omega-kernel`, `omega-audit-panel`, optional `omega-dashboard` | Root compatibility facade crate re-exporting the full Rust API and shipping the `omega-kernel` gatekeeper/runtime CLI |

The source tree currently targets **6.0.0**. Use `cargo add omega-cognitive-kernel` (or the individual workspace crate you need) for the latest published release. For an unreleased local checkout, use a path dependency or a verified full Git commit as described in [INTEGRATING.md](./INTEGRATING.md).

Published release installation remains available through the README only when the corresponding tag or registry version actually exists.

## Publish checklist (topological workspace order)

1. Bump all workspace manifests and lockfiles (or run `.github/workflows/bump-version.yml`)
2. Confirm CI is green and `python3 scripts/check-release-version.py vX.Y.Z` passes
3. Publish in dependency order (automated by `.github/workflows/release-crates.yml`):
   1. `omega-cognitive-core`
   2. `omega-cognitive-agent`
   3. `omega-cognitive-cli`
   4. `omega-cognitive-kernel`
4. Confirm crates.io + docs.rs builds for all 4 crates
5. Align README / docs version pins if needed

## License & Brand

Source code is dual-licensed under `MIT OR Apache-2.0`; trademarks stay with the holder — see [NOTICE](../NOTICE).
