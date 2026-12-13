# Security Boundaries & Governance Red Lines

This document defines the **intended scope**, **safe operating zone**, **non-negotiable red lines**, and **maintainer warning signals** for **Omega Cognitive Kernel** (`omega-cognitive-kernel`), including its adaptive guardrails, MCP Gatekeeper, and `v3.0.0+` Omega Agent Runtime components.

For vulnerability reporting instructions, see [SECURITY.md](SECURITY.md).

## 1. Purpose & Intended Scope

Omega Cognitive Kernel is a **deterministic, bounded-adaptive guardrail and controlled agent runtime infrastructure** written in Rust (with Python PyO3 bindings and CLI tooling).

Its core purpose is defensive: putting hard parameter bounds, fault attribution, fail-closed tool risk gates, Human-in-the-Loop (HITL) approvals, write-ahead `fsync` audit trails, checkpoint rollback, and OS-level resource isolation (`systemd` + Cgroups v2) in front of AI agents, APIs, and automated workflows.

**Safe Zone (Core Engineering Focus):**
- Hard `[min, max]` and `max_step_delta` parameter clamping (`ParameterBound`, `AdaptiveGuard`, `ScopedAdaptiveGuard`).
- Fault attribution and anti-flap hysteresis (`AttributionTracker`, `Shan` / `NotShan` regimes).
- Fail-closed three-tier tool risk classification (`ToolRiskMatrix`: `read_only`, `reversible_write` with pre-execution checkpointing, `destructive` requiring HITL approval).
- TTL-bounded HITL approval suspension/recovery (`ApprovalStore`, `omega-kernel approvals`).
- End-to-end causal observability (`TraceLog`, `AuditLog`, `mcp-view`, `omega-kernel top`).
- Local/private long-term memory with optional encryption (`Vault`) and Linux OS sandboxing (`deploy/systemd/omega-daemon.service`).

## 2. Five Non-Negotiable Red Lines

The maintainers will reject any pull request, feature, or default configuration that crosses any of the following boundaries:

1. **No Self-Modifying Safety Layer:** Adaptive layers (L1/L2) and bounded reflection may adjust only bounded numeric parameters or structured retry prompts. The runtime must **never** dynamically rewrite its own executable code, `ToolRiskMatrix`, `StepBudget` ceilings, HITL approval logic, path whitelists, or audit persistence rules.
2. **Fail-Closed Least Privilege by Default:** Any undeclared tool defaults to `Destructive` under `ToolRiskMatrix::strict_default()`. The project will **never** ship a default mode that bypasses tool risk checks, HITL approval gates, or audit logging.
3. **No Self-Replication, Privilege Escalation, or Autonomous Lateral Movement:** The repository will **never** include built-in capabilities for network scanning, credential harvesting, autonomous deployment to external hosts, or bypassing OS/container/Cgroups sandboxes.
4. **Human Kill Switch & Write-Ahead Audit Always Take Precedence:** Tool invocations must persist durable audit records before execution completes, and human stop controls (`systemctl stop`, `omega-kernel approvals deny`, TTL expiry, `StepBudget` circuit-breakers, and checkpoint rollback) must always retain top priority.
5. **No Over-Claiming Autonomy or Absolute Safety:** Public documentation must describe capabilities in grounded engineering terms and never claim sentience, unsupervised infallibility, or "100% unhackable" security guarantees.

## 3. Explicit Non-Goals & High-Risk Use Disclaimer

Omega Cognitive Kernel is distributed under the dual `MIT OR Apache-2.0` license on an **"AS IS" basis without warranty of any kind** (see [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE)).

- **Not a replacement for host security:** Integrators remain solely responsible for OS hardening, network ingress/egress controls, secret management, TLS/authentication on webhooks and proxies, and tenant isolation.
- **Not certified for unattended safety-critical systems:** Unless independently audited, hardened, and supervised by qualified operators, this software is **not** intended for unattended control of financial transactions, medical devices/decisions, industrial control systems, or critical infrastructure.
- **No endorsement of abusive automation:** While general-purpose schedulers and webhooks are dual-use technologies, this project does not support or endorse unauthorized access, policy/rate-limit evasion against third-party services, or covert automated abuse.

## 4. Early Warning Signals for Maintainers & Contributors

Maintainers and reviewers should pause and conduct an explicit safety review whenever any of the following signals appear in an issue, PR, or architectural proposal:

- Requests to let an LLM automatically approve its own or another agent's HITL `ApprovalTicket`.
- Proposals allowing L1, reflection loops, or external prompts to mutate security policies, allowed path roots, or `StepBudget` ceilings at runtime.
- Execution shortcuts that invoke OS shells or external networks while bypassing `McpToolAggregator`, `ToolRiskMatrix`, or write-ahead `fsync` audit logging.
- Community usage patterns repurposing the runtime for unattended credentialed actions, scraping/evasion, or bypassing third-party guardrails.
- Operational complacency (disabling audit inspection or relaxing `Destructive` gates purely for convenience).

## 5. Dual-Brain Computer Use Security Boundaries (`v3.3.0+` / `v4.0.0`)

The optional `computer-use` feature (`src/dual_brain.rs`, `src/computer_use.rs`, `src/computer_use_desktop.rs`, and Python `DualBrainController`) introduces desktop, browser DOM, and CLI automation under the following additional non-negotiable red lines:

1. **Four-Tier Risk Matrix & Fail-Closed Destructive Gate:** Every proposed action must declare an `ActionRiskTier` (`Read`, `ClickSafe`, `Input`, `Destructive`). Any `Destructive` action proposed by either `FastActor` or `SlowPlanner` is rejected fail-closed (`RouteDecision::RequireApproval`) unless an explicit, non-empty single-use HITL `approval_token` is supplied. Neither model tier may self-mint or bypass approval tokens.
2. **Physical / File Kill Switch Supremacy:** `FileKillSwitch` is checked before every fast-path dispatch, slow-planner recovery, and Alaya macro replay. Engaging the in-memory switch or creating the configured kill-switch file on disk immediately freezes all execution (`RouteDecision::Halted`) and emits an audit trace record.
3. **Structured-First Execution & Bounded Window-Region Vision:** Desktop targets must read the Ubuntu AT-SPI accessibility tree first. Local vision fallback is permitted **only** when the AT-SPI semantic tree is empty (e.g. custom canvas) and **strictly within a validated `WindowRegion` inside the active window bounds**. Out-of-window coordinates and unbounded fullscreen blind scans are rejected fail-closed.
4. **No Shell Interpolation in CLI Targets:** `AllowlistedCliTarget` requires an explicit binary allowlist (empty allowlist denies all) and rejects shell metacharacters (`;`, `|`, `&`, `$`, `` ` ``, `>`, `<`, newlines) fail-closed.
5. **Alaya Distillation vs. Akashic Audit Separation:** `AlayaMacroStore` may distill an `AnchoredMacro` **only** from a verified `WitnessReceipt` with `phase == HealthRegime::ShanAgain`, and permanently forbids `Destructive` steps inside distilled macros. Any UI drift or post-action verification failure immediately revokes the stale macro and escalates to `SlowPlanner`; every execution, escalation, and revocation is recorded in append-only JSONL step traces.
6. **`no_std` Core Isolation:** Core routing protocol and Alaya macro contracts (`src/dual_brain.rs`) remain strictly `no_std + alloc` compatible; OS/desktop/HTTP adapters remain strictly gated behind optional `std` / `computer-use` features.
