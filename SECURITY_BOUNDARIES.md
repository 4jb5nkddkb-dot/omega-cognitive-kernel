# Security Boundaries & Governance Red Lines
This document defines the **intended scope**, **safe operating zone**, **non-negotiable red lines**, and **maintainer warning signals** for **Omega Cognitive Kernel** (`omega-cognitive-kernel`), including its adaptive guardrails, MCP Gatekeeper, and `v3.0.0+` Omega Agent Runtime components.
For vulnerability reporting instructions, see [SECURITY.md](SECURITY.md).

> **Currency note (2027-01):** Sections 1–4 and 6 state the standing governance
> rules. Section 5 is the original dual-brain computer-use boundary set.
> Sections 7–11 were added to cover attack surfaces introduced after the
> original 2026-12-13 revision (Fleet remote dispatch and federated audit,
> LSP semantic rename, the OTel/Prometheus control plane, the Adaptive
> Protocol v1 shadow/active lifecycle, and signed release provenance).
> Every mechanism described below was checked against the current code;
> where prose and code disagree, the code wins and the discrepancy is
> called out in the introducing pull request.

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
- OS-level hard sandboxing for agent tests and synthesized code: `SandboxMode::Strict` is the default (`crates/omega-agent/src/sandbox/mod.rs`) and selects Bubblewrap (Linux), Seatbelt (macOS), or Docker, **failing closed if none is available**. `Host` (direct, unisolated execution) and `Auto` (fallback to host) are explicit opt-ins that emit stderr warnings; they never become the default silently.

## 2. Five Non-Negotiable Red Lines
The maintainers will reject any pull request, feature, or default configuration that crosses any of the following boundaries:
1. **No Self-Modifying Safety Layer:** Adaptive layers (L1/L2) and bounded reflection may adjust only bounded numeric parameters or structured retry prompts. The runtime must **never** dynamically rewrite its own executable code, `ToolRiskMatrix`, `StepBudget` ceilings, HITL approval logic, path whitelists, or audit persistence rules.
2. **Fail-Closed Least Privilege by Default:** Any undeclared tool defaults to `Destructive` under `ToolRiskMatrix::strict_default()`. The project will **never** ship a default mode that bypasses tool risk checks, HITL approval gates, or audit logging.
3. **No Self-Replication, Privilege Escalation, or Autonomous Lateral Movement:** The repository will **never** include built-in capabilities for network scanning, credential harvesting, autonomous deployment to external hosts, or bypassing OS/container/Cgroups sandboxes. The Fleet remote-worker dispatch in Section 7 is *operator-configured, mutually authenticated job execution between known cluster nodes* — it must never grow into unauthenticated or self-propagating lateral movement.
4. **Human Kill Switch & Write-Ahead Audit Always Take Precedence:** Tool invocations must persist durable audit records before execution completes, and human stop controls (`systemctl stop`, `omega-kernel approvals deny`, TTL expiry, `StepBudget` circuit-breakers, and checkpoint rollback) must always retain top priority.
5. **No Over-Claiming Autonomy or Absolute Safety:** Public documentation must describe capabilities in grounded engineering terms and never claim sentience, unsupervised infallibility, or "100% unhackable" security guarantees.

## 3. Explicit Non-Goals & High-Risk Use Disclaimer
Omega Cognitive Kernel is distributed under the dual `MIT OR Apache-2.0` license on an **"AS IS" basis without warranty of any kind** (see [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE)).
- **Not a replacement for host security:** Integrators remain solely responsible for OS hardening, network ingress/egress controls, secret management, TLS/authentication on webhooks and proxies, and tenant isolation.
- **Not certified for unattended safety-critical systems:** Unless independently audited, hardened, and supervised by qualified operators, this software is **not** intended for unattended control of financial transactions, medical devices/decisions, industrial control systems, or critical infrastructure.
- **No endorsement of abusive automation:** While general-purpose schedulers and webhooks are dual-use technologies, this project does not support or endorse unauthorized access, policy/rate-limit evasion against third-party services, or covert automated abuse.
- **Fleet authentication is not encryption:** HMAC node authentication (Section 7) authenticates envelopes; it does not encrypt traffic. Cross-host deployments must use TLS or a private network, as stated in [README.md](README.md).

## 4. Early Warning Signals for Maintainers & Contributors
Maintainers and reviewers should pause and conduct an explicit safety review whenever any of the following signals appear in an issue, PR, or architectural proposal:
- Requests to let an LLM automatically approve its own or another agent's HITL `ApprovalTicket`.
- Proposals allowing L1, reflection loops, or external prompts to mutate security policies, allowed path roots, or `StepBudget` ceilings at runtime.
- Execution shortcuts that invoke OS shells or external networks while bypassing `McpToolAggregator`, `ToolRiskMatrix`, or write-ahead `fsync` audit logging.
- Community usage patterns repurposing the runtime for unattended credentialed actions, scraping/evasion, or bypassing third-party guardrails.
- Operational complacency (disabling audit inspection or relaxing `Destructive` gates purely for convenience).
- Proposals to bind the Fleet worker or the telemetry control plane (Sections 7 and 9) to non-loopback addresses by default, or to accept unsigned envelopes, unsigned audit bundles, or unredacted secret-bearing telemetry attributes.

## 5. Dual-Brain Computer Use Security Boundaries (`v3.3.0+` / `v4.0.0`)
The optional `computer-use` feature (`src/dual_brain/`, `src/computer_use/`, `src/computer_use_desktop.rs`, `src/computer_use_live.rs`, and Python `DualBrainController`) introduces desktop, browser DOM, and CLI automation under the following additional non-negotiable red lines:
1. **Four-Tier Risk Matrix & Fail-Closed Destructive Gate:** Every proposed action must declare an `ActionRiskTier` (`Read`, `ClickSafe`, `Input`, `Destructive`). Any `Destructive` action proposed by either `FastActor` or `SlowPlanner` is rejected fail-closed (`RouteDecision::RequireApproval`) unless an explicit, non-empty single-use HITL `approval_token` is supplied. Neither model tier may self-mint or bypass approval tokens.
2. **Physical / File Kill Switch Supremacy:** `FileKillSwitch` is checked before every fast-path dispatch, slow-planner recovery, and Alaya macro replay. Engaging the in-memory switch or creating the configured kill-switch file on disk immediately freezes all execution (`RouteDecision::Halted`) and emits an audit trace record.
3. **Structured-First Execution & Bounded Window-Region Vision:** Desktop targets must read the Ubuntu AT-SPI accessibility tree first. Local vision fallback is permitted **only** when the AT-SPI semantic tree is empty (e.g. custom canvas) and **strictly within a validated `WindowRegion` inside the active window bounds**. Out-of-window coordinates and unbounded fullscreen blind scans are rejected fail-closed.
4. **No Shell Interpolation in CLI Targets:** `AllowlistedCliTarget` requires an explicit binary allowlist (empty allowlist denies all) and rejects shell metacharacters (`;`, `|`, `&`, `$`, `` ` ``, `>`, `<`, newlines) fail-closed.
5. **Alaya Distillation vs. Akashic Audit Separation:** `AlayaMacroStore` may distill an `AnchoredMacro` **only** from a verified `WitnessReceipt` with `phase == HealthRegime::ShanAgain`, and permanently forbids `Destructive` steps inside distilled macros. Any UI drift or post-action verification failure immediately revokes the stale macro and escalates to `SlowPlanner`; every execution, escalation, and revocation is recorded in append-only JSONL step traces.
6. **`no_std` Core Isolation:** Core routing protocol and Alaya macro contracts (`src/dual_brain/`) remain strictly `no_std + alloc` compatible; OS/desktop/HTTP adapters remain strictly gated behind optional `std` / `computer-use` features.

## 6. Governance and Change Control
- **Single-maintainer reality:** As documented in [docs/MAINTAINERS.md](docs/MAINTAINERS.md), the repository currently has exactly one maintainer with write access. Until a second maintainer completes the documented admission path, review depth rests on CI gates (required status checks on `main`, SHA-pinned workflows registered in [.github/workflow-action-pins.md](.github/workflow-action-pins.md)) rather than human quorum. Maintainers must not list placeholder accounts in `.github/CODEOWNERS` to simulate quorum.
- **Workflow supply chain:** Every external GitHub Action must be pinned to a full 40-character commit SHA and registered in `.github/workflow-action-pins.md`; mutable tags are rejected. Token permissions stay job-scoped and read-only by default, with write permissions granted only to the specific job that needs them (e.g. `id-token: write` + `attestations: write` on the release job only, Section 11).
- **Dependency intake:** Dependabot configuration (`.github/dependabot.yml`) and the weekly dependency-maintenance workflow propose updates; merging them remains a human decision. Security-relevant pins (e.g. the `zbus` patch for RUSTSEC-2026-0752) must be reviewed like code changes.

## 7. Fleet Remote Dispatch & Federated Audit Boundaries (`v9.0` / `v10.0`, #611/#614)
Implementation: `crates/omega-agent/src/fleet/{node_auth,dispatch,federated_audit,audit,store}.rs`, durable store `src/persist/fleet_sqlite.rs` (`SqliteFleetAuditStore`).

**Trust assumptions**
- Cluster membership is provisioned out of band: a node is trusted only if it is registered in `FleetNodeRegistry` with an explicit role (`FleetNodeRole`), cluster/audience binding, and key ID. Unregistered senders have no trust by network position alone.
- Authentication is HMAC-SHA256 over the signed envelope plus optional mTLS leaf-certificate SHA-256 fingerprint pinning (`FleetTransportSecurityMode`); signature, payload-hash, and pin comparisons are constant-time (`ct_eq`).
- Authentication is **not** encryption (see Section 3): payloads cross the wire readable to a passive observer unless the operator terminates TLS or uses a private network.

**Input / write surface**
- `RemoteWorkerServer` accepts signed dispatch envelopes over TCP HTTP/1.1. Request and response bodies are hard-bounded (`MAX_REMOTE_DISPATCH_BYTES` = 256 KiB) with 10-second socket timeouts; the server counts accepted/rejected dispatches and exposes them for audit.
- `FederatedAuditAggregator::ingest_bundle` / `ingest_signed_bundle` accept per-node audit bundles; signed ingestion verifies the envelope via `verify_signed_node_envelope` before any entry is trusted.
- `SqliteFleetAuditStore` persists jobs and SHA-256 hash-chained `FleetAuditEntry` records in WAL mode with `IMMEDIATE` transactions and `0o600` file permissions, so chain appends are gap-free and local tampering is detectable.

**Fail-closed behavior**
- Revoked nodes (`revoked = true` via `FleetNodeRegistry::revoke`) are denied all subsequent envelopes immediately.
- `NonceReplayWindow` is bounded and rejects replayed `(sender_node_id, nonce)` pairs within the clock-skew window; oversized bodies, timeouts, and malformed envelopes are rejected, never partially executed.
- Bundle ingestion re-verifies each node's chain from the genesis hash (`verify_fleet_audit_chain`) and rejects split-brain equivocation — a node presenting a different hash at an already-committed sequence — fail-closed. `verify_all` re-checks every stored chain before load (`load_or_default`) and before save (`save_to`).

**Audit records**
- Every accepted/rejected dispatch, revocation, replay rejection, and equivocation detection is attributable to a node ID and sequence number; the federated root hash (`compute_federated_audit_root`) commits the whole cluster view so divergent node histories cannot be silently rewritten.

## 8. LSP Semantic Inspection & Rename Boundaries (`v10.0`, #613)
Implementation: `crates/omega-agent/src/lsp/{client,types,refactor,mod}.rs`; ReAct tools `lsp_diagnostics`, `lsp_hover`, `lsp_workspace_symbols`, `lsp_rename` in `crates/omega-agent/src/runner/react/tools.rs`.

**Trust assumptions**
- The configured LSP server binary is operator-supplied code executed as a subprocess (`LspStdioClient::start` spawns the spec's command/args). Omega treats its *responses* as untrusted input: every URI, range, and edit is re-validated locally before use.
- The workspace root is the containment boundary: only files under `canonical_repo_root` are readable or writable through this surface.

**Input / write surface**
- Read paths: diagnostics, hover, workspace symbols, definition/references.
- Write path: `lsp_rename_symbol` / `apply_workspace_edit` apply a multi-file `LspWorkspaceEdit` to disk. This is the only LSP surface that writes, and it writes only inside the canonical root.
- Every RPC honors a bounded wall-clock timeout (spec timeout clamped to 500 ms–60 s) on a dedicated reader thread, so a hung server cannot block the agent loop indefinitely.

**Fail-closed behavior**
- `file_uri_to_repo_relative` rejects non-file URIs, `..` traversal, symlink escapes, UNC URIs, and any path inside `.git/`; `validate_rename_identifier` rejects malformed new names before any query runs.
- Edits are validated in memory first: strict non-overlap of ranges, UTF-16 offset mapping, and file/edit count limits are checked before a single byte is written (`dry_run` performs the same validation without touching disk).
- If a write fails part-way, previously written files are rolled back to their snapshotted bytes (best-effort atomic rollback) and the error is returned fail-closed; ReAct rename checkpoints each file on the rollback stack before applying.
- If no LSP server is configured or it fails, queries degrade to the transparent static fallback (word-boundary search) instead of fabricating semantic results; rename without a resolvable identifier errors rather than guessing.
- The ReAct `lsp_rename` tool passes through the same autonomy/budget gating (`check_autonomy`) as other mutating tools.

**Audit records**
- Tool-level outcomes (success/error, backend tag static-vs-LSP) flow into the normal trace/audit records; rollback events are reported as errors, never silently swallowed.

## 9. OTel / Prometheus Control Plane Boundaries (`v10.0`, #615)
Implementation: `crates/omega-agent/src/telemetry/mod.rs` (`OtelTraceBuffer`, `ControlPlaneTelemetryServer`, Prometheus rendering).

**Trust assumptions**
- The control plane is a local observability endpoint, not a public API: the listener is loopback-oriented (`127.0.0.1:0` recommended). Binding it to a routable interface is an operator decision that moves it outside the safe zone.
- Span attributes originate from the agent itself and from tool/host inputs that may carry secrets; attribute keys are therefore treated as hostile until classified.

**Input / write surface**
- Endpoints: `/metrics` (Prometheus text), `/healthz`, `/v10/otel/traces` (OTLP/JSON). Export writes a bounded JSON file via `write_otlp_json_file`.
- Bounds: at most `MAX_OTEL_SPANS` (2,048) buffered spans, `MAX_OTEL_SPAN_ATTRIBUTES` (32) attributes per span, and `MAX_OTEL_EXPORT_BYTES` (4 MiB) per export; oversized exports are rejected.

**Fail-closed behavior**
- `is_sensitive_otel_attribute_key` automatically redacts values whose keys look credential-bearing (`token`, `secret`, `password`, `authorization`, …) at record time, before buffering or export. Redaction is a safety net, not a license to put secrets into attributes.
- Prometheus label values are escaped (`escape_prometheus_label_value`) so untrusted strings cannot inject additional series or labels.
- Inbound `traceparent` headers are parsed strictly (`parse_traceparent`); malformed context is rejected rather than propagated.

**Audit records**
- Telemetry is itself an audit-adjacent record: keep exports (`write_otlp_json_file` outputs) under the same file-permission and retention discipline as trace/audit logs, because even redacted spans disclose operational metadata (timings, routes, tenant IDs).

## 10. Adaptive Protocol v1 — Shadow / Active Lifecycle (`v9`–`v10`)
Implementation: `src/adaptive/` (contracts, session, guard) with the protocol specified in [docs/ADAPTIVE_V1.md](docs/ADAPTIVE_V1.md); Python hosts use the same `propose` / `acknowledge` / `feedback` lifecycle.

**Trust assumptions**
- The host application is the enforcement point: Omega *proposes* bounded parameter snapshots; only the host can apply them. `keep` / `shadow` / `active` are explicit host choices — `active` must be opted into separately and can never be reached by restoring a snapshot.
- First release default is `Keep`: no executable change is produced unless shadow or active is explicitly requested.

**Input / write surface**
- `propose` returns `Keep`, `Shadow(PolicySnapshot)`, or `Active(PolicySnapshot)` for complete, finite, bounded snapshots only; cooldown, risk thresholds, and the single-pending-active-proposal rule per state namespace apply.
- `acknowledge` records execution facts only (actual parameters, execution ID); `feedback` never re-interprets the executed version.

**Fail-closed behavior**
- Shadow snapshots are measurement-only: they do not change live parameters, do not authorize the host application, and must never receive an `Applied` acknowledgement. A shadow response acknowledged as applied, parameter mismatches, generation mismatches, and conflicting duplicate acknowledgements are rejected.
- While an active proposal is pending (`ActiveProposal` / `Applied`-awaiting-feedback / `ReconciliationRequired`), new active requests degrade to `Keep/Pending`; shadow/keep may continue but cannot alter the pending policy. The host must resolve (apply, reject, expire, reconcile) before the next version — v1 deliberately does not support multiple concurrent active writers.
- Idempotency is enforced server-side: the same `request_id` with the same input returns the identical original response (including checkpoint ID); host-side `proposal_id` deduplication is a second layer, not a substitute.

**Audit records**
- Proposals, acknowledgements, feedback, and reconciliations carry correlation IDs (request/proposal/execution) into the audit trail so a shadow-vs-active comparison can be replayed from the original report, commit, and configuration.

## 11. Release Provenance & Installer Verification Boundaries (#617/#620)
Implementation: `.github/workflows/release.yml`, `scripts/verify-release-artifacts.py`, `scripts/install.sh`; procedure in [RELEASING.md](RELEASING.md).

**Trust assumptions**
- `SHA256SUMS.txt` proves an archive matches the published digest; the SLSA build-provenance attestation proves that digest was produced by this repository's tagged release workflow. Neither replaces verifying the download channel itself.
- The attestation covers GitHub Release binaries only. crates.io and PyPI keep their own publishing controls (dry-run / Trusted Publishing) and carry no attestation bundle.

**Fail-closed behavior**
- `scripts/install.sh` requires SHA-256 verification by default (`OMEGA_REQUIRE_SHA256=1`): missing checksums fail closed, mismatches always fail. `OMEGA_REQUIRE_SHA256=0` is an explicit, warned opt-out; it must never become the documented default for downloads.
- The release job is the only job holding `id-token: write` / `attestations: write`; it attests `subject-checksums: out/SHA256SUMS.txt` so one signed attestation binds every asset digest to the workflow run. The bundle is attached as `attestation-<tag>.json` and excluded from `SHA256SUMS.txt` (it describes the artifacts; it is not one).
- Releases published before this mechanism (e.g. `v10.0.0`) have checksums but no attestation; do not claim provenance for them. Verify any attested asset with `gh attestation verify <asset> --repo 4jb5nkddkb-dot/omega-cognitive-kernel`.

**Audit records**
- The attestation is stored in the repository attestations API keyed to the tagged commit and workflow run, giving an independent, queryable provenance record separate from the Release page assets.
