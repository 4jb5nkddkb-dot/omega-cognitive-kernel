# Omega Cognitive Kernel — Frozen v5.0 Contracts

This specification defines the **4 long-term compatibility contracts** frozen for the `v5.x` major series and exposed programmatically via `omega_cognitive_kernel::contracts::V5ContractManifest::current()` (Rust, `no_std + alloc`) and `omega_cognitive_kernel_python.v5_contract_manifest()` (Python SDK).

## Contract 1 — Policy v5 (`policy_version = 5`)

One declarative policy surface governs every model and front-line agent (Claude Code, Cursor, Cline, or local models) without changing guardrails when swapping providers:

- **Four-Tier Risk Matrix:** `Read`, `ClickSafe`, `Input`, `Destructive`.
- **Fail-Closed Destructive Wall:** `Destructive` actions always require an explicit single-use HITL approval token bound to the action context.
- **Explicit Allowlists & Quotas:** Tool/domain/CLI allowlists, step and token budget ceilings, and sandbox container resource caps (`memory`, `cpus`, `pids-limit`, `tmpfs`).
- **Emergency Kill Switch:** File-based or programmatic kill switch halts routing immediately before dispatch.

## Contract 2 — MCP + Sandbox Gateway v5 (`mcp_sandbox_gateway_version = 5`)

External agents connect to one standard MCP entrypoint rather than invoking host binaries directly:

- **Read Pass-Through, Mutating/Engineering Isolation:** Safe read-only queries pass through policy gates; shell, browser, and desktop engineering tools (OpenSCAD, SolveSpace, KiCad) execute inside hard-isolated containers (`--rm`, `--cap-drop=ALL`, `--security-opt=no-new-privileges:true`, `--read-only`).
- **Zero Host Credentials:** Container environments never receive API keys, Git tokens, or host `~/.ssh` / `~/.config` mounts.
- **Artifact Hashing & Audit Coupling:** Every execution emits an auditable record and verifiable artifact hash.

## Contract 3 — Akashic Ledger & Alaya Macro v5 (`akashic_ledger_version = 5`, `alaya_macro_version = 5`)

- **Append-Only Akashic Audit Ledger:** Tamper-evident hash-chained records with bounded line/file limits and fail-closed write propagation.
- **Anchored Snapshot & Weights Schemas:** Anchors `snapshot_schema_version = 7` (`persist::CURRENT_SCHEMA_VERSION`) and `weights_payload_version = 2` (`memory::WEIGHTS_VERSION`). Future schema versions fail closed; older `v5.x` snapshots migrate forward deterministically.
- **Durable, Revocable Alaya Macros:** Only verified `ShanAgain` non-destructive sequences may be distilled; macros support TTL expiration, instant revocation, and tamper detection.

## Contract 4 — Minimal Core Surface v5 (`core_surface_version = 5`)

- **Portability Invariants:** `#![forbid(unsafe_code)]`, `no_std + alloc`, `wasm32`, Rust `1.89` MSRV, and Python 3.10–3.15 (`PyO3`) wheels remain continuously CI-gated.
- **Zero Orphan Modules:** Every exported module in `src/` has an active mainline caller and end-to-end tests. In Phase 2, `introspect::EntropyWatchdog` was wired directly into `DualBrainRouter` for Shannon-entropy fast-action dead-loop escalation.
- **Compatibility Rule (`V5ContractManifest::is_compatible_with`):** Major series and all 4 contract versions must match exactly; peer on-disk schema versions must be `<=` the local build's supported versions.
