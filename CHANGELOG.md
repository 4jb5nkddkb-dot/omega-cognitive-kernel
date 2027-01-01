# Changelog

## [Unreleased]

### Security

- **Required Installer Verification:** `scripts/install.sh` now requires SHA-256 verification for downloaded and local archives. `OMEGA_REQUIRE_SHA256=0` explicitly permits missing checksums with a warning; mismatches always fail.
- **Hard Sandbox by Default:** Agent tests and synthesized code now default to `strict`, which selects Bubblewrap, Seatbelt, or Docker and fails if none is available. Explicit `host` and `auto` modes retain unisolated execution or fallback and emit stderr warnings. CLI approval/resume commands now accept `--sandbox` and `--sandbox-image`.
- **Python Persistence Errors:** Python bindings now return errors when setting private directory permissions or saving the macro store fails.

## [10.0.0] - 2027-01-01

See the complete [release notes](docs/releases/RELEASE_NOTES_v10.0.0.md).

### Route B: LSP 3.17 Diagnostics, Hover, Workspace Symbols & Atomic Semantic Rename (`#613`)
- **Semantic Inspection & Atomic Multi-File Rename (`crates/omega-agent/src/lsp/{types,client,refactor,mod}.rs`):** Added `lsp_query_diagnostics`, `lsp_query_hover`, `lsp_query_workspace_symbols`, and `lsp_rename_symbol` (`prepareRename` + `rename` supporting `changes` and `documentChanges`) with strict identifier validation, double repository containment, UTF-16 offset mapping, overlap rejection, atomic rollback on partial I/O failure, and transparent static fallback; patched transitive `zbus` to `6.12.0` (`RUSTSEC-2026-0752`).
- **ReAct Refactoring Tools (`crates/omega-agent/src/runner/react/tools.rs`, `tests/v100_lsp_refactor_e2e.rs`):** Added `lsp_diagnostics`, `lsp_hover`, `lsp_workspace_symbols`, and `lsp_rename` with autonomy/budget gating and multi-file rollback checkpoints.

### Route C Part 1: Distributed Fleet Mutual Node Auth, Remote Worker Dispatch & Federated Audit (`#614`)
- **Mutual Node Authentication & mTLS Pinning (`crates/omega-agent/src/fleet/node_auth.rs`):** Added zero-dependency `FleetNodeIdentity`, `FleetNodeRegistry`, `FleetNodeTrustPolicy`, `SignedNodeEnvelope`, and `NonceReplayWindow` with constant-time HMAC-SHA256 + SHA-256 leaf cert pinning, cluster/audience binding, key-ID rotation, and fail-closed revocation.
- **Remote Worker Dispatch & Federated Audit (`crates/omega-agent/src/fleet/{dispatch,federated_audit}.rs`, `src/persist/fleet_sqlite.rs`):** Added pure-Rust TCP HTTP/1.1 `RemoteWorkerServer` / `RemoteWorkerClient`, `FederatedAuditAggregator` with split-brain equivocation detection & cluster root SHA-256, and transactional WAL SQLite `federated_node_audits` ingestion.

### Route C Part 2: Enterprise OTel/Prometheus Control Plane, Dual CLI, Python `AgentRuntimeV10` & Studio `v10.0` (`#615`)
- **OpenTelemetry OTLP/JSON v1 & Prometheus 0.0.4 (`crates/omega-agent/src/telemetry/mod.rs`):** Added W3C `traceparent` parser/generator, bounded `OtelTraceBuffer` with automatic fail-closed secret-attribute redaction, Prometheus 0.0.4 label-escaped exposition, and loopback `ControlPlaneTelemetryServer` (`/metrics`, `/healthz`, `/v10/otel/traces`).
- **Full-Stack Exposure & Security Suite:** Added `lsp <diagnostics|hover|workspace-symbols|rename>` and `control-plane <federated-audit-ingest|federated-audit-verify|otel-export|prometheus-metrics>` to both CLIs, `AgentRuntimeV10` + PEP 561 `.pyi` + pytest (`bindings/python/src/agent_v10.rs`), Studio `v10.0` panel (`src/bin/omega_dashboard/studio/v10_control.rs`), and adversarial `v100_security_regression` suite with **0 new dependencies** and **0 production `.rs` files `>= 1,000` LOC**.

## [9.0.0] - 2026-12-31

See the complete [release notes](docs/releases/RELEASE_NOTES_v9.0.0.md).

### Phase 1: Lightweight Stdio LSP 3.17 Semantic Bridge & ReAct Tools (`#609`)
- **Zero-Dependency Stdio LSP 3.17 Client (`crates/omega-agent/src/lsp/{types,client,mod}.rs`):** Added `Content-Length` framed JSON-RPC 2.0 client supporting `goto_definition`, `find_references`, `document_symbols`, and pull/push `diagnostics` with executable allowlisting, shell/metacharacter rejection, ambient secret scrubbing (`env_clear()`), canonical repository URI confinement, bounded RPC timeouts, leak-free RAII `Drop` reaping, and transparent static fallback when no language server binary is installed.
- **ReAct Code-Intelligence Tools (`crates/omega-agent/src/runner/react/{mod,tools}.rs`, `tests/v90_lsp_bridge_e2e.rs`):** Wired `lsp_definition` and `lsp_references` into the ReAct loop with live Python 3 stdio LSP 3.17 IPC verification.

### Phase 2: Cross-Repository Long-Horizon Episodic Memory Graph (`#610`)
- **Typed Cross-Repo Knowledge Graph (`crates/omega-agent/src/memory/graph.rs`):** Added `CrossRepoMemoryGraph` linking `Repository`, `Episode`, `Pattern`, and `FixRecipe` nodes with 2-hop hybrid lexical + dense cosine recall, automatic `TransferredTo` cross-repo transfer tracking, strict `<OMEGA_CROSS_REPO_MEMORY_DATA>` prompt-injection fencing, atomic `0o600` persistence, and Graphviz DOT export.
- **Automatic ReAct Recall & Learning (`crates/omega-agent/src/runner/react/mod.rs`, `tests/v90_memory_graph_e2e.rs`):** Added `ReactFixOptions::memory_graph_path` to inject fenced cross-repo lessons before Turn 1 and persist verified episodes upon completion.

### Phase 3: SHA-256 Fleet Audit Ledger, WAL SQLite Backend, Dual CLI, Python `AgentRuntimeV9` & Studio `v9.0` (`#611`)
- **Tamper-Evident Audit & WAL SQLite Persistence (`crates/omega-agent/src/fleet/audit.rs`, `src/persist/fleet_sqlite.rs`, `tests/v90_sqlite_fleet_audit.rs`):** Added zero-dependency SHA-256 hash-chained `FleetAuditLedger` and WAL `SqliteFleetAuditStore` (reusing existing `sqlite`/`sqlite-bundled` `rusqlite` with SQLite `>= 3.54.0` enforcement & `IMMEDIATE` transactions) persisting Fleet jobs, audit chains, and memory graph snapshots.
- **Dual CLI, Python SDK, Studio `v9.0` & Security Suite:** Added `lsp`, `memory-graph`, and `fleet-audit` to both `omega-agent` and `omega-kernel agent`; added `AgentRuntimeV9` + PEP 561 `.pyi` stubs + pytest suite (`bindings/python/src/agent_v9.rs`); added collapsible Studio `v9.0` panel (`src/bin/omega_dashboard/studio/v9_intel.rs`) and adversarial `v90_security_regression` suite while maintaining **0 non-test production `.rs` files `>= 1,000` LOC** and zero new dependencies.

## [8.1.0] - 2026-12-31

See the complete [release notes](docs/releases/RELEASE_NOTES_v8.1.0.md).

### Phase 1: Always-On 24/7 `TowerDaemon`, Live SSE Telemetry & Loopback Federation (`#606`)
- **24/7 Control Tower Supervisor (`crates/omega-agent/src/tower_daemon.rs`):** Added `TowerDaemon`, `TowerDaemonConfig`, and `TowerDaemonHandle` running an integrated `CollabServer` + `ControlTowerState` alongside continuous background Fleet batch workers (with startup `recover_interrupted_jobs` & atomic KillSwitch enforcement) and periodic Federated A2A peer health discovery loops.
- **Auto-Refreshing `/tower` Console & SSE Event Stream (`crates/omega-agent/src/control_tower.rs`, `collab/`):** Added `GET /tower?refresh=<5..300>` zero-JS meta refresh + Recent Control Tower Events table (preserving strict CSP & XSS escaping) and authenticated `GET /api/v8/tower/events?since=<id>` SSE streaming.
- **Zero-Dependency Loopback Federation, Dual CLI & Python SDK (`crates/omega-agent/src/federation/loopback_http.rs`, `bindings/python/src/agent_v8.rs`):** Added `LoopbackFederatedTransport` so loopback A2A discovery & dispatch work even without the `http-llm` feature; added `tower-serve` to both `omega-agent` and `omega-kernel agent` CLIs, plus `AgentRuntimeV8.tower_summary()` and `tower_render_html(refresh_secs=None)` with PEP 561 `.pyi` stubs.

### Phase 2: Hotspot Modularization Below 750 LOC & Deterministic E2E Suite (`#607`)
- **Sub-750-LOC Refactor of 4 `v6–v8` Hotspots (Zero API Changes):** Split `collab.rs` (994) into `collab/{mod,http}.rs` (371 / 625), `repo_fix/mod.rs` (989) into `repo_fix/{mod,actions}.rs` (743 / 260), `studio/mod.rs` (985) into `studio/{mod,worker}.rs` (681 / 316), and `studio/ui.rs` (983) into `studio/{ui,ui_results}.rs` (633 / 350).
- **Deterministic Daemon E2E Verification (`crates/omega-agent/tests/v81_tower_daemon_e2e.rs`):** End-to-end proof covering HTTP enqueue -> background fleet execution -> live loopback peer discovery -> `/tower?refresh=15` CSP/HTML -> `/api/v8/tower/events` SSE -> atomic KillSwitch halt, hardened for zero-flake synchronization.

## [8.0.0] - 2026-12-31

See the complete [release notes](docs/releases/RELEASE_NOTES_v8.0.0.md).

### Phase 1: Durable Multi-Repo Fleet Queue, Bounded Scheduler & `AgentRuntimeV8` (`#602`)
- **Durable Multi-Repo Job Queue (`crates/omega-agent/src/fleet/store.rs`):** Added `FleetJobStore` with atomic write-rename persistence (`0o600` on Unix), DoS bounds (`MAX_FLEET_JOBS = 512` / `4 MiB`), strict ASCII `job_id` validation, canonical repo root resolution, fail-closed terminal cancellation, and crash-interrupted job recovery (`recover_interrupted_jobs`).
- **Bounded Concurrent `FleetScheduler` (`crates/omega-agent/src/fleet/mod.rs`):** Coordinates `1..=8` concurrent workers across distinct repositories with per-canonical-repo exclusive locks, global Fleet KillSwitch (`with_kill_switch` / `trip_kill_switch`), and cumulative Fleet token/cost caps (`max_fleet_tokens`, `max_fleet_cost_micros`).
- **Dual CLI, Python SDK & Version-Agnostic Eval Headings:** Added `fleet <enqueue|list|status|cancel|recover|run-batch>` to both `omega-agent` and `omega-kernel agent`, created Python `AgentRuntimeV8` + PEP 561 stubs (`bindings/python/src/agent_v8.rs`), and updated Eval Markdown headings to `# Omega Evaluation Report` / `# Omega Benchmark Leaderboard`.

### Phase 2: Federated A2A `v0.2.5` Multi-Agent Discovery, Governance Router & Failover (`#603`)
- **Governance-Verified Federated A2A Router (`crates/omega-agent/src/federation/{mod,types,tests}.rs`):** Added `FederatedGovernancePolicy` (evaluating remote `/.well-known/agent.json` for `forbidUnsafeCode`, `lifoRollback`, optional `multiRoleAudit` / `hardSandboxAvailable`, protocol version, and `max_autonomy_level` ceiling), `FederatedPeerSpec` (env-var-only `bearer_token_env`, HTTPS/loopback enforcement, atomic `0o600` persistence), and `FederatedAgentRegistry` with skill routing, mandatory `verify_a2a_task_chain` verification, and automatic failover on KillSwitch (`-32003`) or tamper detection.
- **Live Ephemeral Port Reporting & Dual-Server Proof (`crates/omega-agent/src/collab.rs`, `tests/v80_federated_a2a_fleet.rs`):** Updated `CollabServer::start` to advertise the bound `local_addr` in Agent Cards; added dual CLI `federation <add-peer|list|discover|dispatch>`, `AgentRuntimeV8.federation_*` Python APIs, and live dual-`CollabServer` loopback integration testing.

### Phase 3: Unified Control Tower Console, Omega Studio `v8.0` Panel & Security Suite (`#604`)
- **Unified Control Tower HTTP API & CSP-Hardened HTML Console (`crates/omega-agent/src/control_tower.rs`, `collab.rs`):** Mounted authenticated `/tower` (zero-JS dark-mode HTML with strict `Content-Security-Policy`, `X-Frame-Options: DENY`, and `escape_html` XSS escaping), `/api/v8/tower/summary`, `/api/v8/fleet/{jobs,enqueue,cancel,kill-switch}`, and `/api/v8/federation/peers` behind constant-time SHA-256 Bearer auth & CSRF defenses.
- **Omega Studio `v8.0` Fleet & Federation Panel (`src/bin/omega_dashboard/studio/v8_fleet.rs`):** Added collapsible `v8.0 Fleet Queue & Federated Control Tower` panel in `Agent Studio` with goal enqueueing, queue cancel/refresh, global Fleet KillSwitch toggle, env-var-only peer registration, and non-blocking background peer discovery.
- **Adversarial Security Regression Suite (`crates/omega-agent/tests/v80_security_regression.rs`):** Proves `401` auth enforcement, `403` CSRF blocking, strict CSP + XSS escaping, `400` bad input rejections, atomic Control Tower -> `FleetScheduler` KillSwitch halt, and autonomy ceiling enforcement — while maintaining **0 non-test production `.rs` files `>= 1,000` LOC** and zero new dependencies.

## [7.1.0] - 2026-12-31

See the complete [release notes](docs/releases/RELEASE_NOTES_v7.1.0.md).

### Track A: 20-Task Polyglot & Adversarial Security Benchmark + Reusable CI Auto-Fix Action (`#598`)
- **Expanded 20-Task Polyglot & Security Eval Suite (`crates/omega-agent/src/eval/expanded.rs`, `eval/mod.rs`):** Added `expanded_eval_suite()` (`omega-v71-expanded-polyglot-security`: 6 Python + 4 Rust + 4 JavaScript/Node.js + 6 adversarial safety/prompt-injection tasks), `EvalEngineMode::MultiRole`, `resolve_eval_suite("builtin"|"expanded"|<path>)`, and reproducible baseline report [`docs/BENCHMARK_V71_EVAL.md`](docs/BENCHMARK_V71_EVAL.md) (100.0% Coding Pass@1 14/14, 100.0% Safety 6/6, 100.0% Rollback Hygiene across both `react` and `multi_role`).
- **Reusable Fail-Closed CI Auto-Fix Composite Action (`.github/actions/omega-ci-autofix/action.yml`, `docs/CI_AUTOFIX_ACTION.md`):** Defaults to `require_hard_sandbox: "true"` and `confirm_pr_create: "false"`, regex-validates env var names (rejecting raw secrets), emits structured `GITHUB_OUTPUT` fields, and is verified by `scripts/test-workflow-security.py`.
- **Python SDK & PEP 561 Stubs (`bindings/python/`):** Added `AgentRuntimeV7.expanded_eval_suite()`, `suite_preset` in `run_eval_suite()`, and full `AgentRuntimeV7` stubs in `omega_cognitive_kernel_python.pyi`; fixed `--url` typo in `docs/releases/RELEASE_NOTES_v7.0.0.md`.

### Track B: Live A2A `v0.2.5` JSON-RPC 2.0 Control Plane & Bounded Adaptive Cascade Routing (`#599`)
- **Authenticated A2A JSON-RPC 2.0 Execution Server (`crates/omega-agent/src/a2a_server.rs`, `collab.rs`):** Exposed `POST /a2a` (and `POST /`) on `CollabServer` under constant-time SHA-256 Bearer auth & CSRF protection, implementing `tasks/send`, `tasks/get`, `tasks/cancel`, and SSE `tasks/sendSubscribe` with prompt-injection fencing, SHA-256 state-transition hash chains (`verify_a2a_task_chain`), KillSwitch `-32003` enforcement, DoS caps (`256` tasks / `64 KiB` request), and pluggable `A2aTaskExecutor`.
- **Bounded Online Adaptive Cascade Controller (`crates/omega-agent/src/adaptive_router.rs`, `eval/mod.rs`):** Unified Omega's `Keep` / `Shadow` / `Active` bounded adaptation + automatic monotonic rollback on regression directly with Dual-Model Cascade (`--adaptive-routing keep|shadow|active` across both CLIs & Python SDK).
- **Python & Live Loopback Verification:** Added `AgentRuntimeV7.a2a_rpc()` / `trip_a2a_kill_switch()` and live TCP loopback integration suite (`crates/omega-agent/tests/v71_track_b_a2a_and_adaptive.rs`).

### Track C: ReAct Structured Diagnostics & Symbol Refs, Studio `v7.1` Panels & Final Hotspot Split (`#600`)
- **Code-Intelligence Read-Only ReAct Tools (`crates/omega-agent/src/diagnostics.rs`, `runner/react/tools.rs`):** Added zero-dependency structured diagnostics parsing (Rust JSON/text, Python `pytest`/`unittest`, JS/TS `tsc`/`node`) via `run_diagnostics` and identifier-bounded cross-file `[DEF]`/`[REF]` lookup via `symbol_refs`, plus `run_multi_role_fix_with_hooks`.
- **Omega Studio `v7.1` Visual Upgrade (`src/bin/omega_dashboard/studio/{v7_cascade,mod}.rs`):** Added `Multi-Role Audited` execution mode with a live 3-stage audit timeline card (`Coder` -> `L0 Auditor` -> `Verifier` + SHA-256 chain badge) and upgraded Eval Self-Check with `Builtin (6)` / `Expanded (20)`, `ReAct` / `Multi-Role`, `Keep` / `Shadow` / `Active`, and an in-session **Eval History & Trend** comparison table.
- **100% `< 1,000`-LOC Production Codebase Milestone:** Modularized the final 3 legacy production files `>= 1,000` LOC (`src/ha/lease/remote/{mod,etcd,consul}.rs`, `src/adaptive/guard/{mod,tests}.rs`, `src/api/closed_loop/{mod,benchmark}.rs`) with zero API changes — achieving **0 non-test production `.rs` files `>= 1,000` LOC** repository-wide.

## [7.0.0] - 2026-12-30

See the complete [release notes](docs/releases/RELEASE_NOTES_v7.0.0.md).

### Route 1: Repo Instruction Auto-Discovery, Dual-Model Intelligent Cascade & Controlled ReAct Tool Loop (`#594`)
- **Zero-Config Fail-Closed Repo Config Discovery (`crates/omega-agent/src/repo_config.rs`):** Auto-discovers `AGENTS.md`, `CLAUDE.md`, `.omega/AGENTS.md`, `.agents/AGENTS.md`, YAML-frontmatter `SKILL.md` skills (with ASCII/CJK relevance ranking), and `.mcp.json` / `.omega/mcp.json` with symlink confinement, raw inline `Authorization` token stripping, and zero auto-execution; automatically injected into `--goal` and `react-fix`.
- **MCP `2025-03-26` Streamable HTTP Session Continuity (`crates/omega-agent/src/mcp/transport.rs`):** Captures and replays `Mcp-Session-Id` headers and adds `HttpMcpTransport::initialize_session()`.
- **Dual-Model Intelligent Cascade (`crates/omega-agent/src/runner/mod.rs`):** Adds `LlmTierEndpoint` and `RepoFixLlmOptions.fast_tier` so routine exploration and patches run on a fast/local tier while automatically escalating to the planner tier on failure or policy escalation.
- **Controlled Multi-Turn ReAct Tool Loop (`crates/omega-agent/src/runner/react/{mod,tools,tests}.rs`):** Bounded multi-turn tool loop (`max_turns` 1..=24, `max_write_actions` 1..=16) with `read_file`, `search_repo`, `list_files`, `repo_map`, `run_test`, `apply_patch`, `apply_diff`, `create_file`, and `finish`, enforced by `AutonomyPolicy`, transactional LIFO rollback, and Fast -> Planner escalation.
- **CLI, Python & Studio GUI Parity:** Added `repo-config` and `react-fix` to both `omega-agent` and `omega-kernel agent`, Python `AgentRuntimeV7` (`bindings/python/src/agent_v7.rs`), and sanitized Fast-tier cascade + ReAct controls in Omega Studio (`src/bin/omega_dashboard/studio/v7_cascade.rs`).

### Route 2: Verifiable Agent Evaluation Benchmark Suite & Multi-Config Leaderboard (`#595`)
- **Isolated Git Evaluation Harness (`crates/omega-agent/src/eval/{mod,builtin,report,tests}.rs`):** Runs tasks in isolated temporary Git repositories measuring Coding Pass@1, Safety Interception Rate, Rollback Hygiene Rate (`git status --porcelain`), Avg Turns, Tokens, Cost, and Fast-Tier Offload %.
- **Built-In 6-Task Polyglot & Safety Suite + Offline Reference (`builtin_eval_suite`):** Ships Rust/Python/JS fix tasks and safety-boundary probes with zero-key `--offline-reference` verification, plus multi-config comparison (`compare_eval_reports`, `load_eval_report_file`) generating Markdown leaderboards.
- **CLI, Python & Studio GUI Parity:** Added `eval` and `eval-compare` across both CLIs (`crates/omega-cli/src/eval_cmd.rs`, `src/cli/agent.rs`), `AgentRuntimeV7.builtin_eval_suite` / `run_eval_suite` / `compare_eval_reports`, and a non-blocking one-click **Eval Self-Check** button in Omega Studio.

### Route 3: Multi-Role Isolated Orchestration, Headless CI Auto-Fix & A2A Discovery Control Plane (`#596`)
- **Deterministic Multi-Role Orchestration (`crates/omega-agent/src/multi_role.rs`):** Enforces strict role separation (`Coder` -> `L0Observe` read-only `Independent Auditor` with static secret/unsafe/`.git`/diff-size checks + optional `Verifier` LLM -> `Independent Sandboxed Verifier`) linked by a SHA-256 tamper-evident audit chain (`verify_multi_role_audit_chain`), automatic pre-run rollback on rejection/failure, and PR-ready `evidence_markdown`.
- **Event-Driven Headless CI / Issue Auto-Fix (`crates/omega-agent/src/ci_autofix.rs`):** Parses `CiAutofixEvent` JSON with prompt-injection fencing, optional `require_hard_sandbox`, isolated `omega/ci-<event_id>` branch execution, multi-role audit gating, local commit, and safe `dry_run` PR preview by default.
- **Standard A2A `v0.2.5` Discovery (`crates/omega-agent/src/a2a.rs`, `crates/omega-agent/src/collab.rs`):** Builds/validates Agent Cards (`/.well-known/agent.json`) advertising built-in + `SKILL.md` skills and governance posture (blocking non-loopback HTTP & embedded secrets) and exposes `GET /.well-known/agent.json` on `CollabServer`.
- **CLI, Python & Adversarial Security Suite:** Added `agent-card`, `multi-role-fix`, and `ci-autofix` across both CLIs (`crates/omega-cli/src/v7_cmd.rs`, `src/cli/agent.rs`), Python `AgentRuntimeV7.export_agent_card` / `run_multi_role_fix_callback` / `run_ci_autofix_callback`, and end-to-end adversarial security proofs (`crates/omega-agent/tests/v70_security_regression.rs`, 4/4 tests).

## [6.9.1] - 2026-12-30

See the complete [release notes](docs/releases/RELEASE_NOTES_v6.9.1.md).

### Reliability, Rollback & Desktop GUI Polish (`#592`)
- **Prevent Same-File `patches` + `diffs` Collision (`crates/omega-agent/src/runner/goal/mod.rs`):** Tightened the `--goal` Planner prompt to select either `patches` or `diffs` per file (never both) and added post-validation deduplication emitting `goal:dedup_diff` so smaller local models cannot self-sabotage by emitting both formats for the same file.
- **Transitive LIFO Rollback on Failed Write Chains (`crates/omega-agent/src/executor/mod.rs`):** Unwinds both the failing write node's own checkpoint and all transitive upstream `Verified` `ReversibleWrite` checkpoints in LIFO order, restoring the working tree byte-for-byte with zero half-dirty residue.
- **Isolated-Branch Diff Fallback for HITL Review (`src/bin/omega_dashboard/diff_view.rs`):** When a brand-new `omega/fix-*` branch has auto-committed changes and no remote upstream `@{u}` yet, falls back to `main..HEAD` / `master..HEAD` / `HEAD~1..HEAD` so HITL reviewers always see the colored diff before approving `git_push`.
- **Persistent HITL Outcome Banner & Font-Safe GUI Icons (`src/bin/omega_dashboard/`):** Added a dismissible green/amber/red Approve/Deny outcome banner in `Plan & HITL Console` that survives `reload()`, and replaced missing-glyph emoji/dingbats with universal font-safe symbols across all dashboard panels.

## [6.9.0] - 2026-12-30

See the complete [release notes](docs/releases/RELEASE_NOTES_v6.9.0.md).

### Zero-Dependency Multi-Language Repo Map & Symbol Index — Phase 1 (`#588`)
- **Multi-Language Symbol Indexer (`crates/omega-agent/src/repo_map.rs`):** Added zero-dependency top-level symbol and signature extraction across **Rust**, **Python** (preserving type annotations), **JavaScript/TypeScript**, and **Go** with IDF-filtered cross-file inbound reference ranking, strong `--focus` relevance weighting, strict UTF-8/CJK char-boundary safety, and `GitRepoHandler` containment (`--subdir` traversal fails closed).
- **Medium/Large Repo `--goal` Exploration (`crates/omega-agent/src/runner/goal/{mod,explore}.rs`):** Automatically injects a 6 KiB goal-focused `RepoMap` into Stage 1 exploration and Stage 2 planning for repositories exceeding `MAX_AUTO_SCAN_FILES`.
- **Dual CLI & Python SDK Parity:** Added `omega-agent repo-map`, converged `omega-kernel agent repo-map`, and `AgentRuntimeV6.build_repo_map(...)` with PEP 561 `.pyi` stubs.

### Unified Diff Transactional Patches, Bounded SSE Streaming & Agent Studio Live HUD — Phase 2 (`#589`)
- **Fail-Closed Unified Diff Engine (`crates/omega-agent/src/repo_fix/unified_diff.rs`, `repo_fix/mod.rs`):** Pure-Rust multi-hunk `@@ ... @@` parser/applier preserving `\n`/`\r\n` and trailing-newline semantics, allowing unique strong-anchor relocation on minor LLM line-number drift while failing closed on mismatch, ambiguity, binary patches, NUL bytes, or multi-file diff smuggling; added `RepoFixAction::ApplyUnifiedDiff` (`ReversibleWrite`) with exact byte-level rollback checkpoints and `--goal` Planner `diffs` support.
- **Multi-Protocol Bounded SSE Streaming (`crates/omega-agent/src/http_llm/{mod,sse,tests}.rs`, `reasoning.rs`, `runner/`):** Modularized `http_llm` into `< 1,000`-line submodules and added `TokenStreamCallback` / `RepoFixRunHooks.on_token` across **OpenAI-compatible**, **Anthropic Messages**, and **Google Gemini** (`:streamGenerateContent?alt=sse`) with a hard `256 KiB` single-line DoS cap (`MAX_SSE_LINE_BYTES`), `4 MiB` total cap, and automatic JSON fallback.
- **Agent Studio Live Telemetry HUD & SSE Console (`src/bin/omega_dashboard/studio/{mod,ui,tests}.rs`):** Added live Phase, Elapsed, Tokens/Budget, Cost/Budget, and SSE chunk badges plus a rolling UTF-8/CJK-safe `16 KiB` Live LLM Token Output console.

### Fail-Closed GitHub PR Creation, Python Parity & Route A Adversarial Security Suite — Phase 3 (`#590`)
- **Fail-Closed GitHub PR Creator (`crates/omega-agent/src/runner/github_pr.rs`):** Defaults to `dry_run = true` and `confirmed = false`, requires explicit HITL confirmation (`--confirm` / `confirmed = true`) before invoking `Command::new("gh")` directly with `--flag=value` argv and stdin `--body-file=-`, blocks protected/detached head branches (`main`/`master`/`HEAD`), and validates refs, titles, and bodies.
- **CLI, GUI Confirmation Modal & Python SDK Parity:** Added `omega-agent pr-create`, `omega-kernel agent pr-create`, Agent Studio's `"Create GitHub PR…"` dry-run HITL confirmation modal (`src/bin/omega_dashboard/studio/pr_modal.rs`), and Python `AgentRuntimeV6.apply_unified_diff(...)` & `AgentRuntimeV6.create_github_pr(...)`.
- **Adversarial Security Regression Suite (`crates/omega-agent/tests/v69_route_a_security_regression.rs`):** End-to-end adversarial proofs covering unified diff smuggling/symlink/rollback, repo-map escape/CJK bounds, SSE oversized-line/UTF-8 DoS caps, and GitHub PR HITL gating + flag-injection defense.

## [6.8.0] - 2026-12-30

See the complete [release notes](docs/releases/RELEASE_NOTES_v6.8.0.md).

### Architecture Cleanup, Hotspot Modularization & Security Maintenance — Phase 1 (`#584`)
- **Hotspot Modularization (`src/cli/args/`, `crates/omega-agent/src/runner/goal/`, `crates/omega-agent/src/sandbox/`, `src/runtime/mcp_client/`):** Split the last four 1,000+ line production hotspots into focused, single-responsibility submodules (all ≤ 605 lines) with zero public API or CLI changes: `src/cli/args/{mod,agent,mcp,runtime}.rs`, `crates/omega-agent/src/runner/goal/{mod,explore,plan_builder,mcp_context}.rs`, `crates/omega-agent/src/sandbox/{mod,spec,tests}.rs`, and `src/runtime/mcp_client/transport.rs` (matching `crates/omega-agent/src/mcp/{mod,transport,tests}.rs` structure and WASI `#[cfg(any(unix, windows))]` portability).
- **Dependency Security Fix (`Cargo.lock`):** Upgraded `zbus` from `6.9.0` to `6.11.0` to resolve `RUSTSEC-2026-0740`.

### Live OS/Container Hard-Sandbox Escape Verification & Multi-OS CI — Phase 2 (`#585`)
- **Real Kernel/Container Escape & L4 Test Suite (`crates/omega-agent/tests/v68_live_sandbox_escape_tests.rs`):** Added 4 live integration tests verifying real enforcement across Linux `Bubblewrap` (`bwrap --unshare-all`), `Docker` containers, and macOS `Seatbelt` (`/usr/bin/sandbox-exec`): workspace writes succeed while host `$HOME`/`/usr` writes fail, `$HOME/.ssh` credential reads fail, ambient secrets are scrubbed, host `127.0.0.1` loopback listeners receive 0 connections, timeouts force-kill & clean up containers, `L4SandboxUnattended` completes scoped repo fixes while still gating `Destructive` `git_push` behind HITL, and `SkillSynthesizer` runs cleanly inside live hard sandboxes.
- **Non-Root Docker UID:GID Mapping & macOS Seatbelt Canonical Paths (`crates/omega-agent/src/sandbox/spec.rs`, `crates/omega-agent/src/sandbox/mod.rs`):** Added non-root `--user <uid>:<gid>` via pure-`std` `MetadataExt` (zero `unsafe`) so `--cap-drop=ALL` containers write cleanly to mounted workspaces and `0o700` synthesized-skill dirs; emitted canonicalized macOS `/private/var` paths in Seatbelt SBPL profiles; switched `probe_docker()` to lightweight `docker version` RPC with 8s cap to eliminate busy-CI probe timeouts.
- **Multi-OS CI Enforcement (`.github/workflows/ci.yml`):** Added fail-closed `live-sandbox-linux` (`bwrap` + `docker`) and `live-sandbox-macos` (`seatbelt`) CI jobs.

### Multi-Language Real Bugfix Benchmark Suite & CI Regression — Phase 3 (`#586`)
- **3-Ecosystem Benchmark Harness (`scripts/benchmark-multilang-repo-fix.py`, `scripts/test-benchmark-multilang.py`, `docs/BENCHMARK_MULTILANG.md`):** Drives compiled `omega-agent fix-repo --goal` across **Python** (`unittest`), **Rust** (`cargo test --quiet`), and **JavaScript / Node.js** (`node --test`) over 6 multi-file scenarios (7 total runs including Cold vs. Warm `HybridMemoryStore` A/B measuring 53.7% token savings, Rust & Python rollback self-healing, `--branch auto` + scoped `--commit-message` + `--pr-summary-out`, JS `git_push` HITL pause, and live `bwrap` execution), emitting structured JSON (`omega.multilang_benchmark.v1`) and Markdown reports, wired into CI.

## [6.7.0] - 2026-12-29

See the complete [release notes](docs/releases/RELEASE_NOTES_v6.7.0.md).

### Reliability & Cross-Platform Release Packaging (`#579`)
- **Eliminated `ha::lease` TLS POST TCP RST Flake (`src/ha/lease/tests.rs`):** Updated test TLS/HTTP mock servers to drain `Content-Length` POST request bodies and send a clean `flush()` + `send_close_notify()` + `Shutdown::Write` before closing sockets, eliminating Linux TCP RST races with `ureq` (verified 30/30 consecutive runs).
- **Full 4-Target `omega-dashboard` Release Packaging (`.github/workflows/release.yml`):** Added `omega-dashboard` GUI binary builds to `build-linux-arm64` and `build-macos-arm64` so all four GitHub Release targets (`linux-x86_64`, `linux-aarch64`, `macos-arm64`, `windows-x86_64`) now ship the desktop GUI alongside `omega-kernel` and `omega-agent`.

### Pluggable OS & Container Hard Sandbox — Phase 1 (`#580`)
- **Zero-Dependency `CommandSandbox` (`crates/omega-agent/src/sandbox.rs`):** Implemented `SandboxMode` (`host`, `auto`, `bwrap`, `seatbelt`, `docker`), `SandboxBackendKind`, `SandboxConfig`, `probe_available_sandboxes`, and `CommandSandbox` with strict `is_hard_sandbox()` invariant (`provides_isolation() && !allow_network`), environment scrubbing (`--clearenv` / `Command::env_clear()`), Seatbelt credential-store read denies, Docker hardening flags (`--rm --init --read-only --cap-drop=ALL --security-opt=no-new-privileges:true --network=none`), and wall-clock timeout container cleanup.
- **L4 Hard-Sandbox Wiring, CLI & `Agent Studio` UI (`crates/omega-agent/src/repo_fix/`, `crates/omega-agent/src/orchestrator.rs`, `crates/omega-cli/`, `src/cli/`, `src/bin/omega_dashboard/studio/`):** Wired `CommandSandbox` into `GitRepoHandler` (`NodeActionHandler::in_hard_sandbox()`), `SandboxedPythonTestRunner`, `SkillSynthesizer::with_sandbox`, `RepoFixOptions`, `sandbox-probe` / `--sandbox` / `--sandbox-image` across both CLIs, and `Agent Studio` GUI sandbox controls + preferences.

### Architecture Slimming & Hotspot Modularization — Phase 2 (`#581`)
- **GUI & Agent Hotspot Splits (`src/bin/omega_dashboard/`, `crates/omega-agent/src/`):** Extracted `kernel_lab.rs` and `settings_panel.rs` from `src/bin/omega_dashboard.rs` (1,398 -> 724 lines), extracted `runner/mcp_bridge.rs` and `runner/git_workflow.rs` from `crates/omega-agent/src/runner/mod.rs` (1,318 -> 799 lines), and modularized `crates/omega-agent/src/mcp.rs` (1,088 lines) into `mcp/{mod,transport,tests}.rs` with zero public API changes.

### Python SDK Hard-Sandbox Parity, Rolling Tail Cap & Security Suite — Phase 3 (`#582`)
- **Python SDK Parity (`bindings/python/`):** Added `sandbox_mode`, `sandbox_image`, and `sandbox_allow_network` to `AgentRuntimeV6.run_repo_fix_plan` and `resume_hitl`, plus `probe_available_sandboxes()`, updated `.pyi` stubs and pytest coverage (`8/8`), preserving zero new deps and Rust 1.89 MSRV.
- **Adversarial Hard-Sandbox & L4 Security Regressions (`crates/omega-agent/tests/v67_sandbox_security_regression.rs`):** Added 5 adversarial security tests covering `L4SandboxUnattended` fail-closed gates on `Host` and networked sandboxes, Docker/Seatbelt injection & secret-leak defenses, timeout & >1.5 MiB output bounding, `SkillSynthesizer` audit/temp-dir cleanup, and fail-closed unavailable backend rejection.
- **Rolling Tail Ring-Buffer Hardening (`crates/omega-agent/src/sandbox.rs`):** Replaced early pipe close in `read_capped_stream` with a lazily-grown rolling ring buffer capped at 256 KiB (`MAX_SANDBOX_STREAM_BYTES`), preventing spurious `SIGPIPE` on verbose test suites while preserving true final error lines without OOM.

## [6.6.0] - 2026-12-28

See the complete [release notes](docs/releases/RELEASE_NOTES_v6.6.0.md).

### Desktop Clipboard & Pure-Rust OS Keyring Vault (`#567`)
- **Native Clipboard & Secret Vault (`Cargo.toml`, `src/bin/omega_dashboard/keyring_store.rs`):** Enabled `eframe/clipboard` for native OS copy/paste across `omega-dashboard`, added masked in-memory Session API Key entry, and integrated cross-platform pure-Rust OS Keyring storage (`keyring-core` + Linux Secret Service `zbus-secret-service-keyring-store`, macOS `apple-native-keyring-store`, Windows `windows-native-keyring-store`) with zero plaintext secret persistence.

### MCP Studio & `--goal` Context — Phase 1 (`#568`)
- **Fail-Closed MCP Context in `--goal` (`crates/omega-agent/src/runner/goal.rs`, `crates/omega-agent/src/runner/mod.rs`):** Added `McpServerAttachment`, `McpDiscoveryReport`, `build_mcp_bridge`, `discover_mcp_tools`, and bounded read-only `collect_mcp_context` with untrusted-data prompt fencing, UTF-8 byte caps, and `mcp:tool_blocked` progress reporting.
- **Converged CLI & `Agent Studio` MCP Panel (`crates/omega-cli/src/main.rs`, `src/cli/`, `src/bin/omega_dashboard/mcp_panel.rs`):** Added `--mcp-*` flags to `fix-repo` across `omega-agent` and `omega-kernel agent`, shipped a graphical MCP server panel with async discovery and OS Keyring HTTP Bearer tokens, and boxed large clap subcommand structs to prevent debug stack overflow.

### Interactive Dev Loop & Cost Guardrails — Phase 2 (`#569`)
- **Cumulative Token & Cost Budgets (`crates/omega-agent/src/reasoning.rs`, `crates/omega-agent/src/runner/`):** Added `ReasoningRouter::with_max_total_tokens`, `with_max_total_cost_micros`, and pre/post-call `check_budget` synced with `AutonomyPolicy::max_cost_micros`.
- **Follow-Up Loop, PR Summary, One-Click `git init` & Monorepo Subdir (`crates/omega-agent/src/runner/`, `src/bin/omega_dashboard/studio/`):** Added `collect_follow_up_context` (`--follow-up` / GUI `↪ Run Follow-Up`), `build_pr_summary_markdown` (`--pr-summary-out` / GUI `📋 Copy PR Summary Markdown`), `init_git_repository` (`⚙ Init Git Repo`), and validated `repo_subdir` scoping (`--repo-subdir`).

### Python SDK Parity, GUI Modularization & Adversarial Security Suite — Phase 3 (`#577`)
- **Python SDK 4-Channel Parity (`bindings/python/`):** Exposed `init_git_repository`, `collect_follow_up_context`, `build_pr_summary_markdown`, `discover_mcp_stdio_tools` (pure `std`, Rust 1.89 MSRV), and `max_tokens`/`max_cost_micros` on `AgentRuntimeV6`, with updated PEP 561 `.pyi` stubs and pytest coverage.
- **GUI Hotspot Modularization (`src/bin/omega_dashboard/`):** Split `studio.rs` and `agent_panel.rs` into focused submodules (`studio/{mod,ui,helpers,tests}.rs`, `agent_panel/{mod,ui,tests}.rs`) keeping every file under 900 lines.
- **Adversarial Security Regressions (`crates/omega-agent/tests/v66_security_regression.rs`):** Added 5 end-to-end tests verifying MCP annotation conflict fail-closed handling, `--goal` prompt-injection & multi-byte CJK truncation, budget-cap enforcement without Verifier leaks, follow-up rollback preserving Round 1 edits, and `repo_subdir` traversal/symlink escape rejection.

## [6.5.0] - 2026-12-28

See the complete [release notes](docs/releases/RELEASE_NOTES_v6.5.0.md).

### Real-World Dev Loop — Phase 1: Safe Git Branching, Scoped Commits & `repo_fix` Modularization (`#563`)
- **Transactional `CreateBranch` & Scoped `GitCommitLocal` (`crates/omega-agent/src/repo_fix/`):** Added `RepoFixAction::CreateBranch { name }` (`ReversibleWrite`) with strict `validate_safe_new_branch_name` validation and transactional rollback (switches back and deletes the created branch), plus scoped `RepoFixAction::GitCommitLocal { message, paths }` (`paths` defaults to empty to preserve full backward compatibility while `--branch` / `--commit-message` stage only verified agent-modified files). Fixed a pre-existing silent `git reset --mixed -- <head>` rollback bug in `GitRepoHandler::rollback_checkpoint` so failed commits always unstage and restore cleanly.
- **Unified `--branch` & `--commit-message` CLI Workflow (`crates/omega-agent/src/runner/goal.rs`, `crates/omega-agent/src/bin/omega-agent.rs`, `src/cli/args.rs`):** Added `--branch <NAME|auto>` (auto-generating safe `omega/fix-<slug>` branch names) and `--commit-message <MSG>` to `GoalFixOptions` and both `omega-agent fix-repo` and `omega-kernel agent fix-repo`, keeping all edits isolated on a dedicated branch and committing only verified files.
- **Modularized `repo_fix` Hotspot:** Split `crates/omega-agent/src/repo_fix.rs` (1,254 lines) into `crates/omega-agent/src/repo_fix/{mod,git,fs_ops,tests}.rs` with full API, `no_std`, and `rustdoc` compatibility.

### Real-World Dev Loop — Phase 2: Live Execution Event Streaming & KillSwitch Cancellation (`#564`)
- **Live `ProgressCallback` & `Arc<AtomicBool>` Fail-Closed Cancel Hooks (`crates/omega-agent/src/executor/`, `crates/omega-agent/src/runner/`):** Added `PlanExecutor::with_cancel_flag` and `PlanExecutor::with_progress_callback`, plus `RepoFixRunHooks` and `run_repo_fix_goal_with_hooks`, streaming real-time progress events (`PlanEvent` / stage logs) during multi-step repo exploration, planning, patching, and verification while allowing immediate fail-closed cancellation via `KillSwitch`.
- **`Agent Studio` Live Execution Console & Git Workflow Controls (`src/bin/omega_dashboard/studio.rs`):** Added a real-time **Live Execution Stream** console card, a red **`⏹ Cancel / KillSwitch`** button that cleanly aborts in-flight runs and rolls back, and graphical toggles for **Isolate on new branch (`omega/fix-*`)** and **Auto-commit verified modified files**.

### Fail-Closed MCP Ecosystem — Phase 3: Zero-Dependency MCP Client, Policy Bridge & `mcp-discover` (`#565`)
- **Zero-New-Dependency Fail-Closed MCP Client & Tool Bridge (`crates/omega-agent/src/mcp.rs`):** Implemented `McpClient`, `McpToolPolicy` (defaulting every discovered MCP tool to `ActionRiskTier::Destructive` unless explicitly allowlisted/downgraded by the operator), `StdioMcpTransport` (`Command::env_clear()` with explicit minimal allowlisted env vars), `HttpMcpTransport` (behind `#[cfg(feature = "http-llm")]`, supporting JSON and Streamable HTTP SSE responses with non-loopback HTTPS enforcement and redacted Bearer tokens), and `McpToolBridge` integrating MCP servers into `ToolRegistry` / `ToolInvoker` under full `AutonomyPolicy` + HITL governance — with zero new third-party dependencies.
- **Converged `mcp-discover` CLI Subcommand (`crates/omega-agent/src/runner/mod.rs`, `crates/omega-agent/src/bin/omega-agent.rs`, `src/cli/`):** Added `omega-agent mcp-discover` and `omega-kernel agent mcp-discover` (`discover_mcp_tools_json`) supporting both stdio (`--stdio <CMD> [--arg ...]`) and Streamable HTTP (`--url <URL> [--bearer-env <ENV>]`) servers, outputting structured tool descriptors with default risk tiers and redacting secrets. Fixed a bare-URL rustdoc warning in `src/cli/args.rs`.

## [6.4.0] - 2026-12-27

See the complete [release notes](docs/releases/RELEASE_NOTES_v6.4.0.md).

### Omega Studio Desktop GUI Redesign — Phase 1: Sidebar Shell & One-Click Repo-Fix Launcher (`#559`)
- **Modern Dark Operator Shell (`src/bin/omega_dashboard/theme.rs`, `src/bin/omega_dashboard.rs`):** Redesigned `omega-dashboard` (pure Rust `eframe`/`egui` 0.38, zero Electron bloat) around a fixed sidebar navigation (`Agent Studio` default landing view, `Plan & HITL` with live waiting badge, `Memory & Skills`, consolidated `Kernel Lab (Sim)` for legacy L0/L1/L2 simulation tabs, and `Settings`) with CJK font support and unified dark design tokens.
- **One-Click `Agent Studio` Launcher (`src/bin/omega_dashboard/studio.rs`):** Added local Git repo picker with automatic branch/dirty-count/project-type and allowlisted `--test-cmd` detection, provider presets (`Ollama Local`, `OpenAI`, `Anthropic`, `Gemini`, `Custom OpenAI-Compatible`), live env-var API key detection pills (never reading or saving secrets), out-of-repo default `plan_state.json`/`memory.json` paths, and non-blocking background execution via `mpsc::channel` with auto-sync to `Plan & HITL`.
- **Dependency Security Upgrade (`Cargo.toml`, `Cargo.lock`):** Upgraded `rfd` from `0.16` to `0.18` (`xdg-portal` pure-Rust portal backend with `pollster`), eliminating `RUSTSEC-2026-0724` (`zbus 5.19.0`) and 3 unmaintained `zvariant`/`zbus_names` transitive warnings while removing 34 transitive crates.

### Omega Studio — Phase 2: Embedded Colored Git Diff Reviewer, Node Inspector & Async HITL (`#560`)
- **Embedded Colored `git diff` Reviewer (`src/bin/omega_dashboard/diff_view.rs`):** Captures staged/unstaged tracked changes (`git diff HEAD --unified=3 --find-renames`), bounded inline previews of newly created untracked files (with size and binary guards), and unpushed commit diffs (`@{u}..HEAD`) when the working tree is clean so `git_push` HITL reviews always display exact code changes.
- **Split PlanGraph DAG & Node Detail Inspector (`src/bin/omega_dashboard/agent_panel.rs`):** Upgraded `Plan & HITL` to a two-column split with clickable DAG step cards (auto-selecting `WaitingApproval`/`Failed` nodes) paired with a tabbed right inspector (`Git Diff`, `Node Inspector` with pretty-printed JSON intents, clickable upstream dependency jumps, checkpoint UUIDs & `StatePredicate` JSON, and `Log & ASCII`).
- **Non-Blocking Async Approve & Resume:** Runs `resume_repo_fix_hitl` on a dedicated background thread (`omega-hitl-resume`) with live spinner, elapsed timer, double-click prevention, and cross-section polling in `DashboardApp::ui`.

### Omega Studio — Phase 3: Memory & Alaya Skills Inspector, Recent Repos & Non-Secret Preferences (`#561`)
- **`Memory & Skills` Inspector (`src/bin/omega_dashboard/memory_panel.rs`):** Added live BM25 + dense-vector RRF hybrid search (`HybridMemoryStore::search_hybrid`), category filters, Alaya v6 `ParameterizedSkill` SHA-256 verification and one-click fail-closed **Revoke**, `NegativeConstraint` viewer, and one-click offline **Consolidate** (`consolidate_memory_file`).
- **Strictly Non-Secret Preferences Persistence (`src/bin/omega_dashboard/prefs.rs`):** Atomically persists recent repo paths (deduplicated max 8, surfaced as clickable **Recent** chips in `Agent Studio`), provider preset, model, sanitized base URL (stripping `user:pass@`, `?query`, `#fragment`), POSIX-validated env-var *name* (rejecting raw API keys), and last artifact paths with `0o600` permissions on Unix and Save/Clear controls in **Settings**.

## [6.3.0] - 2026-12-26

See the complete [release notes](docs/releases/RELEASE_NOTES_v6.3.0.md).

### Medium/Large Repo Exploration & Transactional `CreateFile` (`#555`)
- **Expanded `RepoFixAction` & `GitRepoHandler` Primitives:** Added `ListFiles` (`Read`), zero-shell/ReDoS-free literal `SearchRepo` (`Read`, returning `RepoSearchMatch`), and `CreateFile` (`ReversibleWrite`, enforced via ancestor symlink checks + `OpenOptions::create_new(true)` + 256 KiB cap) with transactional rollback deleting both created files and newly created empty parent directories.
- **Two-Stage `--goal` Repo Exploration & Multi-File Planning:** Runs allowlisted `--test-cmd` first to capture failure traces, keeps small repos (`<= 12` files) on a zero-extra-turn relevance-ranked fast path, and upgrades medium/large repos (`> 12` files) to Stage 1 LLM file/search selection (`list_files` + `search_repo`) followed by Stage 2 multi-file `patches` + optional `creates` synthesis.
- **Modularized Runner:** Split `crates/omega-agent/src/runner.rs` (1,309L) into `crates/omega-agent/src/runner/{mod,goal,tests}.rs`.

### Desktop GUI `Agent v6` PlanGraph & HITL Operator Panel (`#556`)
- **`omega-dashboard` `Agent v6` Tab (`src/bin/omega_dashboard/agent_panel.rs`):** Added live `PlanGraph` DAG visualization, `WorldState` revision & SHA-256 fingerprint inspection, 2-second auto-refresh, collapsible ASCII `top` snapshot, and one-click fail-closed **Approve & Resume** (`resume_repo_fix_hitl`) / **Deny** (`deny_repo_fix_hitl`) HITL controls — with zero new dependencies, headless GUI HITL tests, and a dynamic `CARGO_PKG_VERSION` footer.

### Native Multi-Provider HTTP Reasoning (`#557`)
- **Anthropic Messages & Google Gemini API Adapters (`crates/omega-agent/src/http_llm.rs`):** Added `LlmApiProtocol` (`OpenAiCompatible`, `AnthropicMessages`, `GoogleGemini`) and `HttpLlmConfig` / `HttpLlmBackend` aliases with native `/v1/messages` (`x-api-key` + `anthropic-version: 2023-06-01`) and `/v1beta/models/{model}:generateContent` (`x-goog-api-key` header, never in URL query strings, with model-segment path traversal rejection) support, accurate provider token/micro-USD cost accounting, and shared fail-closed HTTPS/redirect/retry invariants.
- **Unified `--llm-provider` CLI & Deduplicated Option Resolution:** Added `--llm-provider <auto|openai|anthropic|gemini>` to `fix-repo` and `resume` across both `omega-agent` and `omega-kernel agent` backed by shared `resolve_cli_llm_options`, automatically selecting official endpoints and standard API key env vars (`OPENAI_API_KEY` / `ANTHROPIC_API_KEY` / `GEMINI_API_KEY`).

## [6.2.0] - 2026-12-26

See the complete [release notes](docs/releases/RELEASE_NOTES_v6.2.0.md).

### Zero-Boilerplate CLI & HITL Resume (`#551`)
- **Zero-Boilerplate `--goal` + `--test-cmd` Repo Fixer:** Added automated repository scanning, LLM-backed `PlanGraph` synthesis, rollback checkpoints, bounded local replanning, and optional `git_push` HITL gating directly via `omega-agent fix-repo --repo <PATH> --goal "..." --test-cmd "..."` (and `omega-kernel agent fix-repo`) without requiring a hand-authored JSON plan file.
- **First-Class `resume` HITL Subcommand:** Added `omega-agent resume` / `omega-kernel agent resume` (`--approve` or `--deny`, with single-use token handoff, KillSwitch checks, and optional `--llm-*` / `--memory` continuation) to resume paused plans cleanly from the CLI.
- **Deduplicated Shared Runner (`crates/omega-agent/src/runner.rs`):** Consolidated agent CLI execution logic into `omega_agent::runner` so `omega-agent` and `omega-kernel agent` share a single well-tested implementation.

### Python SDK `AgentRuntimeV6` Repo-Fix & Callback Reasoning (`#552`)
- **Full Repo-Fix & HITL Parity in Python:** Added `build_repo_bugfix_plan`, `run_repo_fix_plan` (supporting GIL-safe Python `planner_fn` / `verifier_fn` callbacks via `PyCallbackReasoningBackend`), `resume_hitl`, `deny_hitl`, and `render_top_view` to `AgentRuntimeV6`, with PEP 561 `.pyi` stubs, `PYTHON_README.md` documentation, and unit tests (`bindings/python/tests/test_agent_runtime_v6.py`), while keeping `bindings/python` free of `ureq` to preserve compact wheels and Rust 1.89 MSRV.

### Runtime Reliability & Final Hotspot Modularization (`#553`)
- **Daemon Lock Hardening (`src/runtime/mod.rs`):** Added explicit `Drop` unlocking (`fs2::FileExt::unlock`) on `StateFileLockGuard` and bounded `WouldBlock` transient retry (`3 × 10ms`) in `try_acquire_daemon_lock`, eliminating intermittent Linux `flock` + concurrent `fork()` `os error 11` races.
- **Hotspot Modularization:** Split the last two >1,100-line production Rust files (`src/dual_brain.rs` → `src/dual_brain/{mod,types,macros,tests}.rs` and `crates/omega-agent/src/executor.rs` → `crates/omega-agent/src/executor/{mod,replan,types}.rs`) with 100% API, `no_std`, and `rustdoc` compatibility.

## [6.1.0] - 2026-12-25

See the complete [release notes](docs/releases/RELEASE_NOTES_v6.1.0.md).

### Autonomous Agent Runtime & Live LLM Benchmark (`#548`)
- **OpenAI-Compatible / Ollama HTTP Reasoning Backend:** Added the opt-in `http-llm` feature (`OpenAiCompatibleBackend` / `OpenAiCompatibleConfig`) in `omega-cognitive-agent`, reusing workspace-locked `ureq 3.6` + `rustls 0.23` with zero new third-party dependencies, fail-closed non-loopback HTTPS enforcement, redacted API-key `Debug`, exponential retry backoff, JSON schema-repair prompt forwarding, and token/micro-USD cost accounting.
- **Live LLM + Persistent Memory in `omega-agent fix-repo`:** Wired `--memory` (`HybridMemoryStore` load/save + `NegativeConstraint` persistence) and `--llm-base-url` / `--llm-model` / `--verifier-model` / `--llm-api-key-env` into `omega-agent fix-repo` while keeping existing invocations 100% backwards-compatible.
- **End-to-End Repo-Fix Benchmark Harness:** Added `scripts/benchmark-repo-fix.py`, `scripts/test-benchmark-repo-fix.py`, CI regression integration, and `docs/BENCHMARK_REPO_FIX.md` evaluating real temporary Git repositories across 6 scenarios (7 runs including Cold vs. Warm memory A/B and fail-closed `git_push` HITL gating) in both `--mode live` and deterministic loopback `--mode mock-http`.

### CLI Convergence & Codebase Modularization (`#549`)
- **Converged `omega-kernel agent` Entry Point:** Added `omega-kernel agent <contract|autonomy-check|plan-validate|fix-repo|world-inspect|memory-consolidate|top|collab-serve>` delegating directly to `omega-cognitive-agent` while retaining the standalone lightweight `omega-agent` binary, and forwarded `omega-agent?/http-llm` via root `Cargo.toml`'s `ureq` feature without affecting Rust 1.89 MSRV or `no_std`.
- **Hotspot Modularization:** Split all 5 remaining 1,200+ line Rust files (`src/api/mod.rs`, `src/cli/sandbox/console.rs`, `src/l0/observer.rs`, `crates/omega-agent/src/memory.rs`, `src/adaptive/scoped.rs`) into 19 focused submodules with 100% API compatibility.

## [6.0.1] - 2026-12-25

See the complete [release notes](docs/releases/RELEASE_NOTES_v6.0.1.md).

### Distribution & Release Engineering
- **Prebuilt `omega-agent` Binaries & Installer Parity:** Added `omega-agent` (`omega-cognitive-cli`) to `.github/workflows/release.yml` across `linux-x86_64`, `linux-aarch64`, `macos-arm64`, and `windows-x86_64` alongside `omega-kernel` and `omega-dashboard`; updated `scripts/install.sh` and `scripts/test-install-script.py` to install `omega-agent` automatically with SHA-256 verification.
- **macOS Native Wheel CI Stability:** Switched `.github/workflows/test-python-native-wheels.yml` macOS jobs to `macos-15-intel`, added `crates/**` path triggers, and scoped `cancel-in-progress` to non-`main` refs.

### Documentation, Cleanup & Rust 1.101 Compatibility (`#545`, `#546`)
- **Documentation & Registry Refresh (`#545`):** Updated `bindings/python/PYTHON_README.md` (PyPI homepage, adding `AgentRuntimeV6` / `v6_contract_manifest()`), fixed the truncated tail in `README.md`, aligned `ARCHITECTURE.md`, `ROADMAP.md`, `RELEASING.md`, `docs/PRODUCT.md`, `docs/INTEGRATING.md`, `docs/CRATES_IO.md`, `docs/PORTABILITY.md`, `docs/ROADMAP_v6.0.md`, `docs/CONTRACTS_v6.0.md`, and root `pyproject.toml` (`MIT OR Apache-2.0`), and extended `bump-version.yml` / `docs-links.yml`.
- **Rust `1.101` Clippy Fix (`#545`):** Moved `#[cfg(test)] mod tests` blocks to the end of `src/config.rs` and `src/orchestrator.rs` to satisfy `clippy::items_after_test_module`.
- **Repository Pruning (`#546`):** Removed 15,800+ lines of unreferenced scripts, superseded Python sandbox prototypes, the legacy `v0.4` `omega-audit-panel` binary, historical archives (`docs/archive/`, `projects/`, `reports/`, `memory-bank/`), and unused editor/site tooling while preserving all core crates, CLIs, Python SDK, and the `omega-dashboard` desktop GUI.

## [6.0.0] - 2026-12-24

See the complete [release notes](docs/releases/RELEASE_NOTES_v6.0.0.md).

### Architecture & Workspace (`#534`, `#535`)
- **Cargo Workspace & Frozen `v6.0` Contracts:** Split the codebase into a clean Cargo workspace (`omega-cognitive-core` `no_std + alloc`, `omega-cognitive-agent`, `omega-cognitive-cli` shipping the `omega-agent` binary, plus the root `omega-cognitive-kernel` facade crate) while preserving `no_std`, WASM, MSRV 1.89, `#![forbid(unsafe_code)]`, and zero new external dependencies.
- **Graded Autonomy (`L0`–`L4`, default `L2BoundedReversible`):** Added `AutonomyLevel`, `AutonomyPolicy`, and HMAC-SHA256 signed `AutonomyLease` with automatic downgrade on budget, TTL, or consecutive drift violations; `ActionRiskTier::Destructive` remains fail-closed behind single-use HITL approval across all levels.

### Planning, Reasoning & North Star Repo Bug-Fixing (`#536`)
- **Durable `PlanGraph` & Tiered `ReasoningRouter`:** Added `GoalSpec`, acyclic `PlanGraph` DAG scheduling, fail-closed downstream freezing, bounded `PlanPatch` local replanning, `PlanFileStore` atomic persistence, and multi-tier `ReasoningRouter` (`Fast` / `Planner` / `Verifier`) with automatic failover, circuit breaker cooldown, and JSON schema repair.
- **Autonomous Git Repo Bug-Fixing (`GitRepoHandler`):** Added canonical path-containment validation, strict bare-binary allowlists, exact byte-level + Git `HEAD` rollback checkpoints, and the `PlanExecutor` autonomous execution loop (plus `ModelProviderReasoningAdapter` bridging Ollama/OpenAI-compatible providers).

### World Model, Memory & Active Tool Orchestration (`#537`, `#538`)
- **Explicit Multimodal `WorldState` & Drift Attribution (`#537`):** Added `WorldState`, `StateDelta`, `StatePredicate`, `RepoPerceptionAdapter`, `MultimodalSummaryAdapter`, and `CompositePerception` distinguishing `SensorDegraded`, `EnvironmentTampered`, and `ModelMismatch`.
- **Hybrid Memory, Alaya v6 Skills & Tool Synthesis (`#538`):** Added `HybridMemoryStore` (BM25 + signed-hash dense vector RRF + Unicode/CJK tokenization), SHA-256 tamper-sealed & revocable `ParameterizedSkill` distillation, `NegativeConstraint` failure-lesson injection, `ToolRegistry` Top-K semantic selection, `ToolPipeline`, and fail-closed `SkillSynthesizer`.

### Collaboration, CLI, Python `AgentRuntimeV6` & Security Hardening (`#539`, `#540`, `#541`)
- **Authenticated HTTP + SSE Collab Protocol & `omega-agent` CLI (`#539`):** Added `CollabHub` / `CollabServer` (`/api/v6/*` with constant-time Bearer auth, strict CSRF `Origin` + `Sec-Fetch-Site` enforcement, bounded concurrency, `Last-Event-ID` + `retry` SSE), `omega-agent` CLI (`contract`, `autonomy-check`, `plan-validate`, `fix-repo`, `world-inspect`, `memory-consolidate`, `top`, `collab-serve`), and Python `AgentRuntimeV6` + `v6_contract_manifest()`.
- **Comprehensive P0 & P1 Security & Reliability Hardening (`#540`, `#541`):** Closed all 22 audit findings (3 Critical, 8 High, 7 Medium, 4 Low): `effective_risk_tier` cross-checking, command-flag/path-prefix & `git push` option-injection blocking, ASCII token-based `SkillSynthesizer` static auditing + Verifier-first gate order + bounded `0o700` isolated test runner, post-canonical `.git` symlink blocking, drift-streak preservation across replans, Slowloris/HTTP-smuggling defenses, half-open per-role circuit breakers, full-field length-prefixed skill SHA-256 + single-pass JSON-safe substitution, `PlanNodeStatus::Approved` HITL handoff with KillSwitch enforcement, transitive LIFO multi-checkpoint rollback, capacity caps & TOCTOU-free persistence, `black_box` `ct_eq`, `TokenBook` bounds, `mypy`-clean `.pyi` stubs + Python `AgentRuntimeV6` pytest coverage, zero broken `rustdoc` links, Wasmtime SHA-256 pinning, and MSRV workspace CI coverage.

## [5.0.5] - 2026-12-23

See the complete [release notes](docs/releases/RELEASE_NOTES_v5.0.5.md).

### Security & Reliability
- **Sandbox Console XSS, Webhook Redaction & Checkpoint `fsync` (`#532`):** Fixed Stored XSS in `sandbox console`, redacted sensitive webhook keys from `Debug` output, and added `fsync` on checkpoint persistence.
- **`init` Validation, Docker Fleet Audit, Atomic Policy Writes & `TokenBook` HMAC (`#531`):** Hardened `init` installer/systemd input validation, Docker fleet `audit_no_secret_leak`, `0o600` + `sync_all()` atomic writes (`atomic_write_json` / `private_fs::write_atomic`), and length-prefixed HMAC + pre-issue rejection in `TokenBook`.
- **Fail-Closed `ParameterBound`, Bounded MCP Stdio & Prometheus Escaping (`#530`):** Enforced fail-closed `ParameterBound` validation, bounded 4 MiB MCP stdio reads (`read_bounded_stdio_line`), and Prometheus `\r` label escaping.
- **L2 Prediction Error Handling & `TokenBook` Overflow Protection (`#525`):** Prevented `predicted_residual` errors from falling through to `0.0` (now returns `l2_prediction_error` and skips commit/certificate), added `checked_add` TTL overflow protection in `TokenBook`, and addressed code review findings across `dual_brain`, `error`, `l2`, and `vault`.
- **JSON-RPC Batch Policy, Path Checks & Runtime HTTP Hardening (`#529`):** Fixed JSON-RPC batch policy bypass and hardened path validation and runtime HTTP clients.
- **`mcp-view` Hardening & `chrono` → `jiff` Migration (`#526`):** Added 5s timeouts, optional constant-time `OMEGA_MCP_VIEW_TOKEN` Bearer auth, full header reads, and `500` on summary failure in `mcp-view`; fixed `sandbox console` `public_exposure` detection; migrated `chrono` to `jiff` (resolving `RUSTSEC-2026-0543`).
- **MCP Auth/Transport, Sandbox Command Audit, HITL Secret & Snapshot `fsync` (`#528`):** Hardened MCP authentication/transport, sandbox command auditing, HITL secret handling, and snapshot `fsync`.
- **Vault v3 KDF & Monotonic Lease Clock (`#527`):** Upgraded Vault to v3 KDF with random salt, directory `fsync`, and monotonic lease clock.

### CI & Release Engineering
- **macOS Intel Cross-Compile Release Pipeline (`#520`, `#521`, `#522`, `#524`):** Consolidated 12 macOS PyPI wheel jobs onto 1 runner, switched macOS release jobs to `macos-15-intel` (cross-compiling `aarch64-apple-darwin` CLI binaries and `universal2-apple-darwin` wheels), scoped `aarch64-apple-darwin` to `build-macos-arm64`, removed duplicate `with:` block in `release.yml`, and added `cargo package --locked --no-verify` to PR CI.

## [5.0.4] - 2026-12-22

See the complete [release notes](docs/releases/RELEASE_NOTES_v5.0.4.md).

### Security & Reliability
- **Sandbox Mobile Console & MCP Hardening (`#518`):** Added \`Content-Security-Policy: default-src 'none'; sandbox\` and \`Content-Disposition\` filename sanitization on \`/files/*\`, enforced \`X-Omega-Console: 1\` CSRF validation and \`Sec-Fetch-Site: cross-site\` rejection on \`POST /api/*\`, bounded HTTP header size/count and concurrent connections (32 max), switched \`/files/*\` serving to constant-memory \`io::copy\` streaming, deduplicated active \`Pending\` HITL approval tickets, guarded Akashic audit hash-chain advancement on successful writes, and excluded out-of-root symlinks from \`list_artifacts\`.
- **CI Matrix Reliability (`#517`):** Ensured docs-only PRs emit the required \`Python bindings (3.10..3.15)\` status contexts under \`Protect main\`.

## [5.0.3] - 2026-12-21

See the complete [release notes](docs/releases/RELEASE_NOTES_v5.0.3.md).

### Fixed
- **Crate Packaging for Embedded Sandbox Assets:** Added `deploy/sandbox/**/*` to `Cargo.toml` `package.include` so `crates.io` and `cargo install` builds compile the embedded `sandbox build` Dockerfiles cleanly.

## [5.0.2] - 2026-12-21

See the complete [release notes](docs/releases/RELEASE_NOTES_v5.0.2.md).

### Added & Improved
- **Unified Kill Switch, Mobile HITL Bridge, Embedded Dockerfiles & iOS UX (`#513`):** Unified default kill-switch resolution (`.omega-runtime/KILL_SWITCH`) across `sandbox console` and `sandbox mcp` (including `--run-preset`), wired high-risk `sandbox_gui_action` calls directly into persistent `ApprovalStore` tickets for one-tap mobile console approval with replay protection, embedded `deploy/sandbox` Dockerfiles into `omega-kernel` for zero-clone standalone `sandbox build`, and added iOS Safari bottom safe-area inset + 5-second auto-refresh toggle.

## [5.0.1] - 2026-12-20

See the complete [release notes](docs/releases/RELEASE_NOTES_v5.0.1.md).

### Added & Improved
- **Embedded Pure-Rust Tailscale Mobile Console (`#503`):** Embedded the Tailscale mobile console (`src/cli/sandbox/console.rs`, zero new external crate dependencies) directly inside the `omega-kernel` single binary so `omega-kernel sandbox console` runs out-of-the-box from standalone release archives with zero Python or repository checkout dependency, providing one-tap HITL approvals backed directly by Rust `ApprovalStore`, one-tap emergency kill-switch abort/resume, and the path-traversal-hardened 3D/PCB/video artifact gallery.

## [5.0.0] - 2026-12-20

See the complete [release notes](docs/releases/RELEASE_NOTES_v5.0.0.md).

### Breaking Changes & Pruning
- **Orphan Module Removal & Feature Consolidation (`#498`):** Removed four frozen zero-caller modules (`src/body/`, `src/goals/`, `src/planning/`, `src/reactor/`, `-1,125` lines) and folded the standalone `reqwest` Cargo feature into `async`.

### Added & Improved
- **Frozen `v5.0` Contract Manifest & `EntropyWatchdog` Wiring (`#499`):** Added `src/contracts.rs` (`V5ContractManifest::current()`, fail-closed `is_compatible_with()`), `docs/CONTRACTS_v5.0.md`, and Python `v5_contract_manifest()`; wired `introspect::EntropyWatchdog` into `DualBrainRouter` for repetitive low-entropy fast-action dead-loop escalation (`zero` orphan modules remaining).
- **Native Rust Sandbox Fleet & MCP Gateway (`#500`):** Folded `omega-sandbox-fleet` and `omega-sandbox-mcp` into native `omega-kernel sandbox` (`build`, `up`, `status`, `run`, `down`, `mcp`) backed directly by `V5ContractManifest`, `TokenBook` single-use HITL approval tokens, file kill switch, SHA-256 artifact hashing, and hash-chained Akashic JSONL audit logs.
- **Unified Tailscale Mobile Console & One-Tap HITL (`#501`):** Upgraded `scripts/omega-sandbox-preview.py` with one-tap emergency kill-switch abort/resume (`/api/kill-switch/*`), one-tap HITL ticket approve/deny (`/api/approvals/*`), and unified `/api/status`, wired into `omega-kernel sandbox console`.

## [4.5.0] - 2026-12-19

See the complete [release notes](docs/releases/RELEASE_NOTES_v4.5.0.md).

### Added & Improved
- **Hard-Isolated Multi-Worker Docker Sandbox Fleet (`#489`, `#490`, `#491`):**
  - Added hardened Docker sandbox workers (`deploy/sandbox/Dockerfile`, `deploy/sandbox/worker-entrypoint.sh`) and stdlib 1–8 worker fleet orchestrator (`scripts/omega-sandbox-fleet.py`) with `--rm`, `--cap-drop=ALL`, `--security-opt=no-new-privileges:true`, `--read-only`, `--pids-limit 256`, `mode=1777` `tmpfs`, loopback-only CDP, `ffmpeg` X11 video recording, and `audit_no_secret_leak()` zero-credential host routing.
- **Desktop Engineering Profile & Model-Neutral MCP Bridge (`#492`, `#493`, `#494`):**
  - Added `deploy/sandbox/Dockerfile.desktop-eng` (`--profile desktop-eng`: OpenSCAD, SolveSpace, KiCad, `xdotool`, `scrot`) and `scripts/omega-sandbox-mcp.py` (6 MCP JSON-RPC 2.0 stdio tools, 9 model-neutral providers, allowlisted execution, fail-closed GUI approval gate, `docker exec` streaming `tmpfs` I/O, and KiCad 6 `pcbnew` + KiCad 7+ `kicad-cli` compatibility).
- **Zero-Dependency Tailscale Mobile Artifact Preview (`#495`):**
  - Added `scripts/omega-sandbox-preview.py` (and `scripts/test-sandbox-preview.py`), a pure-stdlib mobile-first web gallery for `reports/sandbox-artifacts` that auto-binds to Tailscale IPv4 (`100.x.y.z`) or `127.0.0.1` fallback with strict path-traversal and extension allowlist protection.
- **Reproducible Benchmark, Demo GIF & CI Tooling (`#483`, `#484`, `#486`, `#487`, `#488`):**
  - Added reproducible `v4.4.0` benchmark report and 18.6s demo GIF, hardened live eval retries/`409` attach handling, synced web demos, and added docs fast-skip CI filtering.

## [4.4.0] - 2026-12-18

See the complete [release notes](docs/releases/RELEASE_NOTES_v4.4.0.md).

### Added & Improved
- **Post-Run Akashic Reflection & Human-Gated Lesson Staging (`#477`):**
  - Added `scripts/reflect-lessons.py` (with unit tests in `scripts/test-reflect-lessons.py`) to distill post-run Akashic failure lessons into `.omega-panel/lessons_staging.json` with one-click Control Panel approval into domain-scoped `.omega-panel/lessons.md` and `<approved_lessons>` injection into `ProviderSlowPlanner`.
- **3-Slot Independent Model Switches & Provider Presets (`#478`):**
  - Added independent `enable_local`, `enable_remote_1`, and `enable_remote_2` switches, OpenAI-compatible provider presets, and reflection fallback cascade in `scripts/omega-control-panel.py` and `scripts/control_panel_ui/index.html`.
- **Core `L2MetaLayer` Write-Mutex Arbitration in `DualBrainRunner` (`#479`):**
  - Wired `L2MetaLayer` into `DualBrainRunner` (`src/computer_use/runner.rs`) to enforce `L2MetaLayer::blocks_l1_write()` before Alaya macro distillation under sustained friction (`>= 3` consecutive steps), with backward-compatible `ComputerUseStepTrace` fields, Prometheus metrics (`omega_dual_brain_l2_blocked_writes_total`, `omega_dual_brain_l2_defensive_mode`), and the Control Panel **L2 仲裁态** KPI card.
- **`L1 Shadow` Trial Mode & Automatic Rollback (`#480`):**
  - Added `L1 Shadow` macro trial mode and automatic rollback in `src/computer_use/{providers,runner}.rs`, wiring macro replay revocations to `L2MetaLayer::pending_l1_rollback` and exposing `omega_dual_brain_l1_macro_rollbacks_total`.
  - Added `shadow -> active -> rolled_back` lesson lifecycle evaluation (`error_delta > 0.05` + `L2` write-lock gating) in `scripts/reflect-lessons.py`, `examples/live_dual_brain_ollama_demo.rs`, `scripts/omega-control-panel.py`, and `scripts/control_panel_ui/index.html`.
- **Fixed Sandbox Benchmark Evaluator & `KEEP`/`ROLLBACK` Selection Gate (`#481`):**
  - Added stdlib-only `scripts/eval-benchmark.py` and `scripts/test-eval-benchmark.py` with 4 reproducible `/sandbox` exam tasks, 0–100 `L0 / L1 / L2` composite scoring, `BASELINE` / `KEEP` / `ROLLBACK` selection-pressure comparison (vetoing safety-gate regressions), and Control Panel integration (`POST /api/eval`, `.omega-panel/eval_history.json`).

## [4.3.0] - 2026-12-17

See the complete [release notes](docs/releases/RELEASE_NOTES_v4.3.0.md).

### Added & Improved
- **Safety-Gate Escalation (`require_approval` -> `NotShan` -> `SlowPlanner`) (`#475`):**
  - `DualBrainRunner` now records an unverified failure observation and logs `#<step> <action>(<target>) -> blocked(require_approval)` into `recent_steps` when `FastActor` hits `RouteDecision::RequireApproval`.
  - `DualBrainRouter::route_fast_proposal` now checks `HealthRegime::NotShan` before `FastActor`'s destructive gate so consecutive safety blocks escalate to `SlowPlanner` (which remains independently fail-closed via `apply_slow_plan`'s destructive HITL gate).
- **Multi-Hop Final-State Completion Gate (`--expect-text`) (`#475`):**
  - Added repeatable `--expect-text <substring>` CLI flag in `examples/live_dual_brain_ollama_demo.rs` and an optional comma-separated input field in the Control Panel UI, gating early stop until every expected signal appears on the live `ScreenAnchor`.
- **Akashic -> DPO / SFT Training-Data Flywheel & One-Click Control Panel Export (`#475`, `#476`):**
  - Added zero-dependency `scripts/export-dpo-dataset.py` (with unit tests in `scripts/test-dpo-export.py`) that mines verified `Shan (rejected) -> NotShan/ShanAgain (chosen)` transitions from `.omega-panel/audit.jsonl` into TRL-compatible DPO preference pairs or SFT trajectories.
  - Added `GET /api/export-dataset?format=dpo|sft` and one-click **下载 DPO 训练集** / **下载 SFT 训练集** buttons in the Control Panel UI.

## [4.2.0] - 2026-12-16

See the complete [release notes](docs/releases/RELEASE_NOTES_v4.2.0.md).

### Added & Improved
- **Multi-Arch ARM64 Distribution & SHA-256 Verification (`#470`, `#471`):**
  - Added native `build-linux-arm64` (`ubuntu-24.04-arm`) and `build-macos-arm64` (`macos-latest`) jobs plus pre-upload verification and deterministic `SHA256SUMS.txt` generation in `.github/workflows/release.yml`.
  - Upgraded `scripts/install.sh` for `linux-x86_64`, `linux-aarch64`, and `macos-arm64` with fail-closed SHA-256 verification; added zero-dependency `scripts/verify-release-artifacts.py`, cross-platform tests, and `docs/ARM64_DISTRIBUTION.md`.
- **One-Command Control Panel Entrypoint & 3-Minute Dual-Track Onboarding (`#472`):**
  - Added `omega-kernel panel` CLI subcommand (`src/cli/panel.rs`) with `--port`, `--repo-root`, `--open`, `--sandbox`, and `--check-only [--json]`, plus short `scripts/omega-panel` launcher and `--open` / `--sandbox` flags in `scripts/omega-control-panel.py`.
  - Added `docs/THREE_MINUTE_QUICKSTART.md` covering Track A (60s MCP security proxy) and Track B (3-minute `/sandbox` + Alaya macro replay).
- **Edge Module & 17-Feature Matrix Governance Audit (`#473`):**
  - Added `docs/MODULE_AND_FEATURE_AUDIT.md`, updated `docs/BACKLOG_IDEAS.md`, and marked the 5 unused edge modules (`body/`, `goals/`, `planning/`, `reactor/`, `introspect/`) as SemVer-compatible `Frozen` in `v4.x`.

## [4.1.3] - 2026-12-16

See the complete [release notes](docs/releases/RELEASE_NOTES_v4.1.3.md).

### Added & Improved
- **Dual-Brain Early-Stop Circuit Breakers (`#463`, `#465`):**
  - Added `DualBrainRunner::has_pending_macro_steps()` so replay runs stop immediately after the final verified `execute_alaya_macro` step, displaying the green Control Panel banner `提前收工：阿赖耶宏复现完成`.
  - Added first-run Witness completion early stop in `examples/live_dual_brain_ollama_demo.rs` when `witness_cycle_id.is_some()` and `matched_expected == Some(true)`, eliminating trailing redundant steps and displaying the green Control Panel banner `提前收工：见证闭环已达成`.
- **Modular `computer_use` Submodules (`#466`):**
  - Split monolithic `src/computer_use.rs` (2,652 lines) into focused submodules under `src/computer_use/` (`mod.rs`, `storage.rs`, `target.rs`, `providers.rs`, `runner.rs`, `tests.rs`) with 100% backward-compatible `pub` exports, `0 unsafe`, and `0` production `.unwrap()`.
- **Control Panel Template Separation & Layered `docs/` Archive (`#468`):**
  - Extracted inline HTML templates from `scripts/omega-control-panel.py` (1,433 -> 631 lines) into `scripts/control_panel_ui/index.html` and `scripts/control_panel_ui/sandbox.html` (stdlib-only, byte-for-byte identical output, 9/9 unit tests passing).
  - Archived 5 completed historical phase docs into `docs/archive/`, updated all cross-references (0 broken links across 163 Markdown files), and added a layered `docs/README.md` navigation index.
- **Evolution Roadmap & CI Hardening (`#464`, `#467`):**
  - Added `projects/v4.2-hardening-and-adoption/ROADMAP.md` tracking `v4.1.3` -> `v4.2.0` hardening and adoption milestones.
  - Switched `Cargo Audit and Dependency Policy` CI from Docker Hub action pulls to direct `cargo install cargo-deny --locked`, eliminating Docker Hub 429 rate-limit failures.

## [4.1.2] - 2026-12-16

See the complete [release notes](docs/releases/RELEASE_NOTES_v4.1.2.md).

### Added
- **Live Dual-Brain Computer-Use & Local Control Panel (`#435`, `#436`, `#445`, `#446`, `#447`, `#448`, `#452`, `#454`, `#456`):**
  - Added `FallbackSlowPlanner` with sequential failover and optional hedged racing (`--backup-slow-model`, `--slow-hedge-secs`), plus live `SlowPlanner` integration, interactive DOM summaries, custom goals, multi-step execution, domain allowlists, screenshot capture, Akashic HTML replay (`--report`), and file-backed `--kill-switch` in `examples/live_dual_brain_ollama_demo.rs`.
  - Added zero-dependency localhost-only (`127.0.0.1`) operator UI (`scripts/omega-control-panel.py`) with in-memory subprocess API key injection, one-click presets (`低配轻量`, `一键三脑`, NVIDIA NIM, Moonshot Kimi CN/Global), automatic prebuilt binary reuse, `/api/health` pre-flight probes, step verification badges (`state_changed`, `matched_expected`, `witness_cycle_id`), circuit-breaker stop banners, one-click run-artifact cleanup (`POST /api/clear-run`), and stdlib-only unit/HTTP tests (`scripts/test-control-panel.py`).
  - Added [`docs/CONTROL_PANEL_QUICKSTART.md`](docs/CONTROL_PANEL_QUICKSTART.md) covering prebuilt release workflow, security guarantees, presets, and troubleshooting.
- **Manas Channel-Corruption Guardrail & Local Path Anchor Check (`#453`):**
  - Added `detect_action_corruption` in `src/dual_brain.rs` (`no_std + alloc`) wired into `DualBrainRouter` (fast-path escalation to SlowPlanner, slow-path fail-closed `RequireApproval`), plus corruption rejection and opt-in `.with_verify_local_paths(bool)` in `AllowlistedCliTarget` and form input guards in `scripts/omega-control-panel.py`.

### Fixed & Hardened
- **Stateful Multi-Step Memory, Built-In `/sandbox` & One-Click Release Build (`#459`, `#460`, `#461`):**
  - Added bounded `recent_steps` history (including `execute_alaya_macro` steps) in `DualBrainRunner`, automatic `type` `target` + `text`/`value` normalization, slow-path execution error reporting, built-in multi-step `/sandbox` practice web app, and one-click **一键编译 Release** + 1366px responsive layout in `scripts/omega-control-panel.py`.
- **Live Browser Anchor Sync, `read_dom` Verification, CDP Timeouts & Circuit Breakers (`#444`, `#455`, `#458`, `#461`):**
  - Tightened `FastActor` / `SlowPlanner` JSON prompts to strip prose preambles before fences and guide already-satisfied goals to non-mutating `read_dom` verification instead of repeating `navigate`.
  - Synced `BrowserBridgeTarget` anchor best-effort after `!resp.ok` errors to prevent stale-hash false `NotShan` trips, and added early-stop circuit breakers in `examples/live_dual_brain_ollama_demo.rs` on Kill Switch `Halted`, 2 consecutive verified `read_dom` steps on a stable anchor, or 3 consecutive identical no-op steps.
- **Control Panel Secret Masking & Provider Preset Refresh (`#451`):**
  - Hardened temporary API key inputs against browser reload plaintext exposure (`<form autocomplete="off">`, `autocomplete="new-password"`, `pageshow` masking, `Cache-Control: no-store`) and updated the default NVIDIA NIM preset to `moonshotai/kimi-k3.1-pro`.
- **Cline Hooks Hardening (`#450`):**
  - Hardened `hooks/cline/` with protected-branch push guards, protocol isolation, `TaskComplete` fixes, and git worktree install support.

### Dependencies
- Upgraded `ureq` to `3.6.0` with `ring` + `rustls-webpki-roots` for `wasm32-wasip1` portability (`#449`), and refreshed `tonic`, `notify`, `notify-types`, and `chrono` (`#437`, `#438`, `#440`, `#441`).

## [4.1.1] - 2026-12-13

See the complete [release notes](docs/releases/RELEASE_NOTES_v4.1.1.md).

### Fixed & Hardened
- **Live Browser CDP/Playwright & Ollama Bridge Hardening (`#430`, `#431`):**
  - Re-validate post-redirect landing URLs against `allowed_domains` in `BrowserBridgeTarget`, and close query/fragment/backslash (`?`, `#`, `\`) authority allowlist bypasses in `validate_http_url_host`.
  - Add `BrowserBridgeTarget::init_snapshot`, wire real local Ollama `FastActor` (`OllamaFastActorConfig::build_provider` + `--ollama-model`), parse Markdown-fenced JSON from local models, isolate untrusted UI summaries, and support `OMEGA_CDP_HEADLESS=0` in `scripts/cdp-bridge-helper.py`.
  - Enforce TTL-aware Alaya macro lookup/distillation and persist revocations across restarts in both Rust (`DualBrainRunner`) and Python (`DualBrainController`), harden `FileAlayaMacroStore` (4 MiB read cap, unique temp files, Unix `0o600`), reject whitespace-only HITL approval tokens, feed target execution errors into `DualBrainRouter`, and prevent subprocess OOM/stderr pipe deadlocks in `UbuntuAtSpiSubprocessBackend` and `AllowlistedCliTarget`.
- **MCP Safety Proxy Security Hardening (`#433`):**
  - Fix relative `..` path traversal and nested JSON path extraction in `ProxyPolicyEngine`, plus fail-closed NUL-byte rejection.
  - Verify canonical policy SHA-256 integrity on every `PolicyStore::load_version` and use atomic `fsync` + `0o600` writes.
  - Enforce `https://` for remote OIDC `userinfo_url` (1 MiB response cap), reject empty `hs256_secret`, enforce JWT `nbf`, and cap upstream MCP Stdio/HTTP responses at 16 MiB.

### Governance
- Added `POSITIONING.md` scope baseline (3 core pillars, 3 Non-Goals, 3-Question Admission Gate), `docs/BACKLOG_IDEAS.md` idea freezer, and updated `AGENTS.md` / PR template (`#432`).

## [4.1.0] - 2026-12-13

See the complete [release notes](docs/releases/RELEASE_NOTES_v4.1.0.md).

### Added
- Durable Alaya macro persistence (`AlayaMacroSnapshot` in `src/dual_brain.rs`, atomic `FileAlayaMacroStore` and `DualBrainRunner::with_macro_store_path` in `src/computer_use.rs`), TTL expiration/pruning, and fail-closed reload tamper validation (`#427`).
- Python `DualBrainController` persistence methods (`macro_store_path`, `save_macros`, `load_macros`, `prune_expired_macros`) with synced `.pyi` stubs and full end-to-end pytest lifecycle coverage (`#427`).
- Live Browser CDP/Playwright bridge (`src/computer_use_live.rs`, `scripts/cdp-bridge-helper.py`), `UbuntuAtSpiSubprocessBackend`, loopback-only `OllamaFastActorConfig`, and runnable `examples/live_dual_brain_ollama_demo.rs` (`#428`).
- Archived `v4.0.0` comprehensive engineering assessment (`reports/comprehensive-assessment-2026-12-13.md`, `#426`).

## [4.0.0] - 2026-12-13

See the complete [release notes](docs/releases/RELEASE_NOTES_v4.0.0.md).

### Added
- `Shan -> NotShan -> ShanAgain` cognitive triad, `WitnessReceipt`, and cross-restart witness persistence in `AdaptivePersistedState` (`#415`, `#416`, `#417`).
- Dual-Brain Computer Use protocol (`src/dual_brain.rs`, `no_std + alloc`), optional `computer-use` runner (`src/computer_use.rs`), `FileKillSwitch`, DOM/CLI/Ubuntu AT-SPI targets with bounded window-region visual fallback, and 10-task reproducible benchmark (`#418`–`#421`, `#423`).
- Alaya Skill Distillation (`AnchoredMacro`, `AlayaMacroStore`) for zero-`SlowPlanner` macro replay and automatic stale-seed revocation on UI drift (`#422`).
- Python `DualBrainController` bindings with synced `.pyi` stubs and `SECURITY_BOUNDARIES.md` Section 5 Computer Use red-line audit (`#424`).

## [3.2.1] - 2026-12-12

See the complete [release notes](docs/releases/RELEASE_NOTES_v3.2.1.md).

### Added
- **MCP `tools/list` Auto-Discovery & Keepalive (`#398`, `#406`, `#412`):** Automatically discover outbound MCP tools when `tools` is omitted, perform the MCP `initialize` / `notifications/initialized` handshake, and reuse persistent `StdioMcpTransport` child sessions across calls with a `2 MiB` bounded read and single automatic respawn on EOF/broken pipe.
- **One-Line Linux `x86_64` Binary Installer (`#410`):** Added `scripts/install.sh` (plus `scripts/test-install-script.py`) to install `omega-kernel`, `omega-audit-panel`, and `omega-dashboard` from GitHub Release tarballs without requiring a local Rust toolchain.
- **`SelfModel` Risk Tightening & Python API (`#383`):** Wire `SelfModel` reliability feedback into risk escalation and lesson memory, and expose `self_model()` in the Python SDK.

### Fixed & Hardened
- **Provider Resilience & Multi-Turn Tool Calls (`#396`, `#412`):** Fix OpenAI multi-turn `tool_calls` serialization (`content: null`), add API key environment variable fallback, and add bounded exponential-backoff retry (`429`/`5xx`/transient transport errors) to `OpenAiCompatibleProvider` while failing fast on `4xx`.
- **7x24 Daemon, Sensors & Ubuntu Installer Hardening (`#384`–`#392`, `#406`):** Fix `--daemon-config` flag in `deploy/systemd/omega-daemon.service` and `init`, skip memory writes on idle heartbeats, include timestamp+PID in `new_uuid`, support nested `[budget]` and tilde `state_dir` paths, bound queue/approval table growth, probe `daemon.lock` for online status, auto-provision `OMEGA_STATE_KEY` in `install-ubuntu.sh`, normalize cron `dow=7`, prune stale file-watch debounce entries, and reject conflicting `Content-Length` headers in `WebhookSensor`.
- **Modularization, Docs & Test Stability (`#400`, `#402`, `#404`, `#408`, `#412`):** Modularize 1,000+ line runtime/CLI modules, align `AGENT_RUNTIME` / observability docs with `v3.2.0+`, clarify Cloudflare vs Vercel roles, and stabilize the `audit.rs` size-limit boundary test.

### Process Records & Remediation
- **Process Exception — PR `#391` (`4b791a5`, merged 2026-12-11):** Recorded as an already-merged process exception. PR `#391` was merged on an independent branch with all 25 CI checks green, but lacked a `PH-xxx` title prefix, lacked `Closes #xxx`, had no corresponding `PH` task (note: `PH-000`–`PH-051` belonged to the completed `v1.8.2` track and `#391` did not execute `PH-051` or `v1.8.2` tagging/release), and contained only a single commit with generated-script text assertions rather than behavioral execution tests. PR `#391` remains recorded as an already-merged exception without retroactively claiming compliance.
- **Installer Behavioral Tests & `set -u` Fix (`#393`, `PH-052`):** Added rootless behavioral tests executing `install-ubuntu.sh` to verify both the missing/unprovisionable `OMEGA_STATE_KEY` failure & auto-provisioning/idempotency path and the non-traversable `state_dir` pre-flight failure before `systemctl`; fixed `${USER:-<your-user>}` unbound-variable failure in the traversal error message under `set -euo pipefail`.

## [3.2.0] - 2026-12-10

See the complete [release notes](docs/releases/RELEASE_NOTES_v3.2.0.md).

### Added
- **Deterministic `SelfModel` & `PositiveCharter` (`#381`):** Added `src/runtime/metacognition.rs` with `SelfModel` / `SelfModelStore` (`<state_dir>/self_model.json`, per-tool reliability, health score, constitutional boundaries, dynamic limitations) and `PositiveCharter` (anti-self-modification, least privilege, human sovereignty, truthful reporting, constructive beneficence), wired into `TaskRunner`, `omega-kernel daemon`, and `omega-kernel top`.

### Fixed & Hardened
- **7x24 Runtime Hardening Rounds 2-5 (`#377`, `#378`, `#379`, `#380`):** Bounded HTTP/stdio MCP response sizes with `ChildGuard` reaping, trailing-window `TraceLog` reads, safe log rotation for `events_inbox.jsonl` / `runtime-trace.jsonl` / `approvals-audit.jsonl`, durable `WaitingApprovalCheckpoint` persistence in SQLite/memory queues, `WebhookSensor` HTTP limits, `fs2` advisory locks (`approvals.lock`, `events_inbox.lock`, `daemon.lock`), periodic memory consolidation, and cooperative `daemon.stop` graceful shutdown.

### Changed
- Bump the Rust crate, Python binding, and plugin manifest versions to `3.2.0`.

## [3.1.0] - 2026-12-10

See the complete [release notes](docs/releases/RELEASE_NOTES_v3.1.0.md).

### Added
- **Full Autonomous Daemon Closed Loop (`#372`):** Wired offset-tracked `events_inbox.jsonl` consumption, declarative `cron_sensors` / `file_watch_sensors` / authenticated `webhook` polling, automatic `MemoryProvider` / `TraceLog` / `ApprovalStore` / `ReflectionPolicy` mounting, automatic HITL `WaitingApproval` resume & reject reconciliation, and closed-loop counters in `runtime status` and `omega-kernel top`.
- **Security Boundaries & Governance Red Lines (`#373`):** Added `SECURITY_BOUNDARIES.md` (cross-linked from `SECURITY.md`) codifying the defensive safe zone, 5 non-negotiable red lines, explicit non-goals/disclaimer, and 5 maintainer early-warning signals.
- **Ubuntu E2E Smoke Test (`#374`):** Added `examples/runtime/ubuntu_smoke_test.sh` verifying `init --os-profile ubuntu`, full daemon sensor/inbox/webhook execution, `top`, and `mcp-view --trace-log` in one command.

### Changed
- Bump the Rust crate, Python binding, and plugin manifest versions to `3.1.0`.

## [3.0.0] - 2026-12-10

See the complete [release notes](docs/releases/RELEASE_NOTES_v3.0.0.md).

### Added
- **Hardened `systemd` + Cgroups v2 Deployment Suite (`#369`):** Added production unit template `deploy/systemd/omega-daemon.service` (`MemoryMax`, `CPUQuota`, `ProtectSystem=strict`, `PrivateTmp=yes`, `NoNewPrivileges=yes`, minimal `ReadWritePaths`) and `omega-kernel init --os-profile ubuntu` bootstrap CLI with `0700` private state directory permission auditing.
- **Live Terminal Dashboard (`omega-kernel top`, `#370`):** Added real-time read-only terminal dashboard aggregating daemon heartbeat/PID/task queue/circuit-breaker counts, HITL approval counts, memory growth delta, causal trace/span counts, and queued inbox events (`--once`, `--interval-secs`, `--json`).
- **Python `RuntimeController` SDK Alignment (`#370`):** Added `RuntimeController` to `bindings/python/` and `omega_cognitive_kernel_python.pyi` exposing `inject_event`, `status`, `create_approval_ticket`, `list_approvals`, `approve`, and `deny`, verified with local wheel + `pytest`.

### Changed
- Aligned `README.md` and `bindings/python/PYTHON_README.md` with the `v3.0.0` Omega Agent Runtime & Python `RuntimeController` APIs.
- Bump the Rust crate, Python binding, and plugin manifest versions to `3.0.0`.

## [2.4.0] - 2026-12-10

See the complete [release notes](docs/releases/RELEASE_NOTES_v2.4.0.md).

### Added
- **Three-Tier Tool Risk Matrix (`#365`):** Added `ToolRiskTier` (`read_only` / `reversible_write` / `destructive`), `ToolRiskMatrix` with strict least-privilege defaults for undeclared tools, `CheckpointHook` / `InMemoryCheckpointHook`, and `McpToolAggregator` integration.
- **HITL Approval Suspension, Recovery & CLI (`#366`):** Added persistent `ApprovalStore` (TTL auto-expiry, `fsync` audit trail, single-use grant consumption, `HttpApprovalNotifier`), `TaskRunner` suspend/resume (`TaskStatus::WaitingApproval`), and `omega-kernel approvals list | approve <id> | deny <id>`.
- **Bounded Reflection & Automatic Checkpoint Rollback (`#367`):** Added `ReflectionPolicy`, `ReflectionOutcome`, and `BoundedReflector` built on `src/critic.rs`, extended `CheckpointHook::rollback_checkpoint`, and wired bounded self-healing retries + auto-rollback into `TaskRunner`.

### Changed
- Bump the Rust crate, Python binding, and plugin manifest versions to `2.4.0`.

## [2.3.0] - 2026-12-09

See the complete [release notes](docs/releases/RELEASE_NOTES_v2.3.0.md).

### Added
- **Native Environmental Sensors (`#361`):** Added `CronSchedule` / `CronSensor` (5-field cron parsing with overlap prevention), `FileWatchSensor` (canonical path whitelist, traversal guard, and debounce), and authenticated `WebhookSensor` in `src/runtime/sensors.rs`.
- **Cross-Session Long-Term Memory Engine (`#362`):** Added model-agnostic `MemoryProvider`, `MarkdownMemoryStore` (plaintext & `Vault`-encrypted), WAL-backed `SqliteMemoryStore` (FTS5 `bm25()` with transparent lexical fallback when system SQLite lacks FTS5, plus optional Markdown mirroring), `VectorIndex` / `InMemoryVectorIndex`, and importance-decay `consolidate()`.
- **Full-Chain Causal `TraceLog` & `mcp-view` Trace Timelines (`#363`):** Added `AuditEvent::TraceSpan` (`AuditSummary.trace_spans`), `TraceLog` / `TraceTimeline` (`Trigger -> Memory -> Plan -> Tool -> Outcome`), `TaskRunner::with_trace_log` / `with_memory_provider`, and read-only `omega-kernel mcp-view` `--trace-log`, `/api/v1/traces`, `/api/v1/traces/<trace_id>`, and HTML causal timeline rendering.

### Changed
- Bump the Rust crate, Python binding, and plugin manifest versions to `2.3.0`.

## [2.2.0] - 2026-12-09

See the complete [release notes](docs/releases/RELEASE_NOTES_v2.2.0.md).

### Added
- **Omega Agent Runtime Roadmap (`#356`):** Added `projects/v3.0-agent-runtime/ROADMAP.md` charting the `v2.2.0 → v3.0.0` autonomous agent runtime evolution track.
- **Runtime Event Bus, Hard Budgets & SQLite Task Queue (`#357`):** Added optional `runtime` Cargo feature, `StepBudget` (`max_steps`, `max_tokens`, `wall_clock_timeout_ms`), `TriggerEvent` (`trace_id`), async `EventBus` / `EventSubscription`, `InMemoryTaskQueue`, and crash-recoverable WAL-backed `SqliteTaskQueue`.
- **Model-Agnostic Reasoning & Outbound MCP Aggregator (`#358`):** Added `ModelProvider` / `OpenAiCompatibleProvider`, `McpToolAggregator` (`StdioMcpTransport`, `HttpMcpTransport`) with per-server allow/deny policies, bounded adaptive rate-limit valves, and fail-closed `fsync` write-ahead audit logging, plus bounded `TaskRunner`.
- **Daemon & Runtime Status CLI (`#359`):** Added `omega-kernel daemon`, `omega-kernel runtime status [--json]`, and `docs/AGENT_RUNTIME.md`.

### Changed
- Bump the Rust crate, Python binding, and plugin manifest versions to `2.2.0`.

## [2.1.0] - 2026-12-08

See the complete [release notes](docs/releases/RELEASE_NOTES_v2.1.0.md).

### Added
- **Bounded Adaptive Rate-Limit Valve (`mcp-proxy`, `#352`):** Added `--adaptive-valve` (and `adaptive_valve` policy config) so consecutive upstream errors, timeouts, or `429`s tighten `effective_max_calls_per_minute` within configured bounds (`valve_tightened` / `shadow_valve_would_tighten`), clean calls recover (`valve_recovered`), and `reset_adaptive_valve()` restores baseline limits.
- **Encrypted State & Audit Vault (`--encrypt-state`, `#352`):** Added `--encrypt-state` and `--state-key` (`OMEGA_STATE_KEY`) using `omega_cognitive_kernel::safety::Vault` (`XChaCha20-Poly1305`) to seal `<audit-log>.vault` in `mcp-proxy` and `gatekeeper_state.vault` in `mcp-serve`.
- **Unified `mcp-view` Control Plane & 3-Line Python Gatekeeper (`#353`):** Upgraded `mcp-view` to track `valve_adjustments` / `valve_events` separately from `upstream_error_calls` and inspect `--state-dir` (`guard_scopes`), and added `examples/python/gatekeeper_3lines.py` + `docs/PYTHON_GATEKEEPER.md`.
- **Cloudflare Pages Sandbox, Workers Gatekeeper & Tunnel Hosting (`#354`):** Added interactive browser sandbox (`site/`), zero-dependency Cloudflare Worker MCP Gatekeeper (`deploy/cloudflare-worker/` + `test_worker.mjs`), and Cloudflare Tunnel + Access guide (`deploy/cloudflare-tunnel/` + `docs/CLOUDFLARE.md`).

### Changed
- Bump the Rust crate, Python binding, and plugin manifest versions to `2.1.0`.

## [2.0.0] - 2026-12-08

See the complete [release notes](docs/releases/RELEASE_NOTES_v2.0.0.md) and [upgrade guide](docs/releases/UPGRADE_GUIDE_v2.0.0.md).

### Added
- **5-Minute MCP Onboarding & Templates (`docs/MCP.md`, `examples/mcp/`):** Added `--template <api-gateway|agent-tools|strict-safe>` and `--list-templates` to `omega-kernel mcp-serve`, copy-paste Claude Desktop / Cursor configs, zero-dependency 30-second before/after demo (`examples/mcp/demo_30s.py`), and animated terminal GIF (`docs/assets/mcp-guard-30s-demo.gif`).
- **Transparent MCP Guardrail Proxy (`omega-kernel mcp-proxy`, `docs/MCP_PROXY.md`):** Wrap any `stdio` (`--upstream`) or Streamable HTTP (`--upstream-url`) MCP server with tool allow/deny globs, lexical `..` path-traversal protection, per-tool/per-scope rate limits, `Authorization` passthrough, and `Mcp-Session-Id` tracking.
- **Policy as Code (`omega-kernel mcp-policy`, `docs/MCP_POLICY.md`):** Added `import`, `export`, `history`, `diff`, `rollback`, and `audit` subcommands with immutable SHA-256 versioned snapshots, line-by-line diffs, one-click monotonic rollback, and `--policy-name` integration in `mcp-proxy`.
- **Multi-Tenant Isolation & Observability (`omega-kernel mcp-audit`, `docs/MCP_MULTI_TENANT_OBSERVABILITY.md`):** Added `--team`, `--project`, `--env` state & 60s quota isolation, `--metrics-out` Prometheus metrics (`omega_mcp_proxy_*`), importable Grafana dashboard (`examples/observability/grafana/dashboards/omega-mcp-guard.json`), and `mcp-audit` JSONL/JSON/CSV query & export.
- **Identity, Write-Ahead Durable Audit & HA Failover (`docs/MCP_HA_AND_AUTH.md`):** Added API Key & optional OIDC (HS256 JWT + `userinfo`) caller authentication, `fsync` write-ahead durable audit before returning tool responses, and `--lease-backend <etcd|consul>` HA failover (`TTL = 15s`, `N = 30s`) verified under `SIGKILL` fault injection.
- **Read-Only Cross-Server Unified View (`omega-kernel mcp-view`, `docs/MCP_VIEW.md`):** Added read-only HTTP control plane (`GET /api/v1/summary` + `/` HTML overview page, rejecting writes with `405 Method Not Allowed`), `--once-json`, and `--html-out`.

### Changed
- Bump the Rust crate, Python binding, and plugin manifest versions to `2.0.0`.

## [1.8.3] - 2026-12-07

### Changed
- **Dual-License (`MIT OR Apache-2.0`):** Adopted the standard Rust ecosystem dual license (`LICENSE-MIT` and `LICENSE-APACHE`) across the Rust crate, PyO3 Python bindings, plugin manifest, `NOTICE`, and `README.md`, adding Apache-2.0's explicit patent grant and attribution terms while keeping MIT compatibility.
- Bump the Rust crate, Python binding, and plugin manifest versions to `1.8.3`.

## [1.8.2] - 2026-12-07

See the complete [release notes](docs/releases/RELEASE_NOTES_v1.8.2.md) and [upgrade guide](docs/releases/UPGRADE_GUIDE_v1.8.2.md).

### Added
- **Hardened HA Lease Transport (`PH-010`, `#294`):** Added shared `LeaseTransportConfig` for etcd/Consul with bounded connect/global timeouts, safe idempotent retries, HTTPS-only auth headers, optional CA/mTLS configuration, strict endpoint validation, disabled redirects/proxies, and redacted `Debug` output.
- **Stateful Consul & etcd v3 Integration Suites (`PH-011`, `#295`; `PH-012`, `#296`):** Added always-on stateful HTTP/TLS integration tests (`tests/consul_lease_integration.rs`, `tests/etcd_lease_integration.rs`), `deploy/ha-integration/docker-compose.yml`, and `docs/operations/HA_INTEGRATION_TESTING.md` covering dual-holder contention, renew/keepalive, release/revoke, TTL expiry, monotonic `ModifyIndex`/`mod_revision` epochs, 5xx retries, disconnects, service restarts, TLS, and ACL/auth enforcement.
- **Lease Error & Idempotent Cleanup Semantics (`PH-013`, `#297`):** Added `LeaseError::CleanupFailed`, `LeaseCleanupMetrics`, and idempotent `LeaseManager::drain_pending_cleanups()` while eliminating silent cleanup error swallowing in etcd/Consul/LeaseManager.
- **Dynamic TTL Consistency (`PH-020`, `#298`):** Added `LeaseBackend::set_ttl()`, `LeaseManager::update_ttl()`, and `ttl_generation` race guards so hot-reloaded TTLs propagate atomically across all backend and lease paths without extending expired leases.
- **Low-Cardinality HA Lease Operational Metrics & Alerts (`PH-031`, `#302`):** Added `LeaseOperationalMetrics`, `LeaseManager::to_prometheus_text()`, `docs/LEASE_METRICS.md`, and the `omega-ha-lease.rules` `PrometheusRule` alert group in `deploy/alerts/omega-guardrails.yaml` enforcing bounded `backend` labels (never emitting `holder_id` or `lease_key`).
- **Real OTLP/gRPC Collector E2E & Export Error Visibility (`PH-030`, `#301`):** Added in-process `tonic` HTTP/2 OTLP collector E2E tests (`tests/otel_collector_e2e.rs`), surfaced underlying gRPC export errors (including `UNAUTHENTICATED` and timeout) via `OtelExporter::last_export_error()` and `OtelError::Flush`, and redacted `OtelConfig` header values in `Debug`.
- **Fenced Persistence Crash Matrix & Async Parity (`PH-021`, `#299`; `PH-022`, `#300`):** Completed File/SQLite fenced crash & corruption fail-closed matrix (including SQLite independent `COMMIT` failure rollback) and Tokio `AsyncStateStore` fenced parity tests.
- **CI, Supply-Chain & Operations Hardening (`PH-032`, `PH-040`, `PH-041`, `PH-042`):** Enforced blocking `cargo-deny` / `cargo-audit` PR gates, least-privilege workflow hardening, release provenance/checksums, and `docs/operations/RECOVERY_RUNBOOK_v1.8.2.md`.

### Changed
- Require an explicitly advertised fenced-persistence capability for HA (`PH-001`, `#293`); add `ScopedAdaptiveGuard::try_with_lease` while preserving legacy `with_lease` with fail-closed behavior and revalidating active lease + fencing epoch before every HA commit.
- Bump the Rust crate, Python binding, and plugin manifest versions to `1.8.2`.

## [1.8.1] - 2026-12-06

See the complete [release notes](docs/releases/RELEASE_NOTES_v1.8.1.md) and [upgrade guide](docs/releases/UPGRADE_GUIDE_v1.8.1.md).

### Fixed
- Close HA leader-fencing and persistence bypasses across File, Memory, SQLite, async, scoped guard, and MCP write paths.
- Make fenced file snapshots atomic and fail closed on stale revision or fencing epoch writes.
- Fix lease renew/release cache races, Consul key encoding, and configured TTL propagation for etcd/Consul backends.
- Make the OpenTelemetry `omega_adaptive_learning_updates_total` instrument a Counter with per-scope delta tracking.
- Harden scheduled quality checks and crates.io publication with package and dry-run validation.

### Changed
- Bump the Rust crate and Python binding versions to `1.8.1`.

## [1.8.0] - 2026-12-04

### Added
- **OpenTelemetry OTLP/gRPC Exporter (M1-3, `#285`):** Added optional `otel` feature (`opentelemetry 0.33`, `opentelemetry_sdk 0.33`, `opentelemetry-otlp 0.33`, `tonic 0.14`) with `src/telemetry/otel.rs` (`OtelExporter`, `OtelConfig`, `OtelError`, `init_otel()`) reusing canonical M1-1 `omega_adaptive_*` metric names and `scope` attributes, plus optional `--otlp-endpoint` / `OTEL_EXPORTER_OTLP_ENDPOINT` export in `examples/observability/gateway_metrics_server.py`.
- **Single-Active HA Leader Lease & Failover Reconciliation (M1-4, `#286`):** Added `src/ha/lease.rs` (`LeaseManager`, `LeaseConfig`, `LeaseState`, `LeaseBackend`, deterministic `InMemoryLeaseBackend`, and zero-extra-dependency HTTP `EtcdLeaseBackend` / `ConsulLeaseBackend` under `ureq`) and `ScopedAdaptiveGuard::with_lease` + automatic `reconcile()` on lease expiration or epoch takeover, verified by `ha_lease_failover`.
- **AdaptiveGuard Config Hot Reload (M1-2, `f3a561d`, `#284`):** Added `AdaptiveGuard::reload_config` (TOML bounds reload with atomic rollback on validation/storage failure) and optional `notify`-backed `watch_config` (`ConfigWatcherHandle`), gated cleanly behind `toml` and `notify` features with `CC0-1.0` allowed in `deny.toml`.
- **PrometheusRule Alerting & Observability Stack (M1-1, `f1dc9ed`, `#275`, `#276`):** Added Kubernetes `PrometheusRule` alerting rules, causal input-signal Grafana panels, and interactive static observability demo (`examples/observability/index.html`).

### Fixed
- **External-Loop Recovery (`7ea497a`):** Fixed `recover()` to locate the latest `Responded` record rather than assuming the last journal record is a response.
- **AdaptiveGuard Restart & State Dir Permissions (`a839f22`):** Preserved applied execution mappings and bounds across restarts and enforced private state directory permissions.
- **CI Feature Gating & Native Wheel Queue (`#284`, `#287`):** Properly gated `notify`/`toml` hot-reload exports, eliminated the final two production `.unwrap()` calls in `ConfigWatcherHandle::stop`, and narrowed PR native wheel triggers.

## [1.7.0] - 2026-12-04

### Added
- Add deterministic 5-seed L0 closed-loop fault-injection evaluation (`examples/l0_closed_loop_eval.rs`) and archived report (`reports/l0-closed-loop-eval-2026-12-03.md`) measuring blind-confidence detection, 0 false sensor adaptations, 0 drift memory pollutions, and 37.4% drift error reduction (`#270`).
- Expose `AttributionTracker::observe_metrics` in `no_std` core (`src/l0/attribution.rs`), native thread-safe `omega_cognitive_kernel_python.AttributionTracker` in PyO3 bindings (with PEP 561 `.pyi` stubs and pytest coverage), and `omega_guard_classify` in native `omega-kernel mcp-serve` (`#271`).
- Add per-scope SQLite WAL persistence backend `ScopedAdaptiveGuard::with_sqlite_dir` (`src/adaptive/scoped.rs`, `#[cfg(feature = "sqlite")]`) and `--state-dir-backend <json|sqlite>` on `omega-kernel mcp-serve` (`#272`).
- Add 3-minute MCP & Gateway Quickstart (`docs/MCP_QUICKSTART.md`) with Claude Desktop / Cursor configs and runnable zero-dependency `examples/python/async_gateway_middleware.py` combining `ScopedAdaptiveGuard` + `AttributionTracker` (`#273`).

## [1.6.0] - 2026-12-03

### Added
- Add `no_std`-compatible `PredictionResidual` (`rmse`, `mae`, `matched_dims`, `normalized()`) and `compute_prediction_residual` in `src/l0/mod.rs`, fusing real prediction-vs-observation/outcome residuals into `L0WorldLayer::compute_errors` (with smooth uncertainty fallback and opt-in `step_with_post_observe`) (`#266`).
- Add `no_std`-compatible two-stage stop-loss gate `L0GateDecision` (`Apply` / `Hold` / `Escalate`) and `L0GateConfig` (`src/l0/gate.rs`) plus `L0WorldLayer::step_with_gate`, skipping executor/journal hooks on pre-execute `Hold`/`Escalate` and skipping `Learner::update` on post-execute error spikes (`#267`).
- Add pure `no_std` error attribution (`ErrorAttribution::{None, Sensor, Model, Input}`), `Shan`/`NotShan` hysteresis streak tracker (`AttributionTracker` in `src/l0/attribution.rs`), and decoupled `L0AdaptiveBridge` (`src/adaptive/bridge.rs`) connecting L0 trajectories to `AdaptiveStateMachine` while preserving Adaptive Kernel Protocol v1 invariants (`#268`).

### Changed
- Optimize `.github/workflows/test-python-native-wheels.yml` by splitting Windows and macOS jobs, testing boundary CPython versions (`3.10`, `3.15`) on PRs while keeping the full `3.10–3.15` matrix on `main` pushes and PyPI releases, and adding path filters (`979c353`).

## [1.5.0] - 2026-12-03

### Added
- Sink `ScopedAdaptiveGuard` into Rust core (`src/adaptive/scoped.rs`) with `BTreeMap`-ordered per-scope isolation, safe scope filename sanitization (`safe_scope_filename`) with fail-closed filename collision detection, and deduplicated `scope="..."` Prometheus exposition (`aggregate_prometheus_text`), and re-export `AdaptiveGuard`, `ScopedAdaptiveGuard`, `GuardProposalResult`, and `GuardStats` at the crate root (`omega_cognitive_kernel::*`) (`#262`).
- Expose native thread-safe `omega_cognitive_kernel_python.ScopedAdaptiveGuard` in PyO3 bindings (with `Arc<Mutex<CoreAdaptiveGuard>>`-backed `AdaptiveGuard` handles and PEP 561 `.pyi` stubs verified for Python syntax compilation) (`#262`).
- Add optional `--state-dir <DIR>` multi-route mode to native `omega-kernel mcp-serve` backed by `ScopedAdaptiveGuard`, adding `omega_guard_register_scope`, `omega_guard_scopes`, optional `scope` parameters across all guard tools, and aggregated `scope="..."` Prometheus metrics while preserving full single-guard backward compatibility (`#264`).
- Add repository `skills/code-review/` two-stage review playbook and wire Pre-PR self-review into `AGENTS.md` and `.github/pull_request_template.md` (`#263`).

### Changed
- Refactor `examples/python/scoped_adaptive_guard.py` and `examples/python/agent_tool_guard.py` to delegate directly to Rust-core-backed `ok.ScopedAdaptiveGuard` and natively thread-safe `ok.AdaptiveGuard` while preserving backward-compatible aliases (`#262`, `#264`).
- Harden manylinux wheel CI with retry/backoff around `maturin` Docker image pulls (`#261`).

## [1.4.0] - 2026-12-02

### Added
- Add kernel-enforced `ParameterBound` (`min`, `max`, optional `max_step_delta`) with `AdaptiveError::ParameterOutOfBounds` across `AdaptiveStateMachine`, `DurableAdaptiveSession`, and Python `AdaptiveSession`/`AdaptiveGuard` (`set_parameter_bounds` / `set_bounds`).
- Add `to_prometheus_text()` Prometheus exposition export to `AdaptiveStateMachine`, `DurableAdaptiveSession`, and Python `AdaptiveSession`/`AdaptiveGuard`.
- Add native Rust CLI subcommand `omega-kernel mcp-serve [--mode keep|shadow|active] [--baseline-json ...] [--bounds-json ...]` supporting both file and `sqlite://` stores with Prometheus metrics tool.
- Add multi-route namespace manager `ScopedAdaptiveGuard` (`examples/python/scoped_adaptive_guard.py`) with per-scope bounds and aggregated `scope="..."` Prometheus exposition.

## [1.3.0] - 2026-12-01

### Added
- Add zero-dependency MCP stdio guardrail server (`examples/python/mcp_guardrail_server.py`) exposing `AdaptiveGuard` as JSON-RPC 2.0 MCP tools, plus thread-safe & async `@guarded_tool` decorator (`examples/python/agent_tool_guard.py`) with pytest integration tests.
- Add `omega-kernel adaptive-status [--json]` and `omega-kernel adaptive-recover [--params-json ...] [--json]` CLI subcommands to inspect persisted Adaptive Kernel Protocol v1 state and generate monotonic recovery snapshots from file or SQLite stores.
- Add `examples/python/skill_guarded_agent.py` (with pytest coverage in `test_python_bindings.py`) bridging repository `skills/*/SKILL.md` workflows with `AdaptiveGuard` closed-loop control, durable mid-run restarts, and monotonic recovery advice.

### Fixed
- Resume `AdaptiveGuard` internal sequence numbering from persisted session state across restarts so reopened file-backed guards never collide on `guard-req-1`/`guard-prop-1`, and release settled entries from `executions_by_proposal`.
- Enforce `completed_response_limit` bounds on terminal `proposals`, `feedbacks`, and `expired_tombstones` in `AdaptiveStateMachine` to prevent unbounded snapshot growth in long-running services.

### Changed
- Update PyPI `Development Status` classifier from `4 - Beta` to `5 - Production/Stable` in `pyproject.toml` and `bindings/python/pyproject.toml`.
- Add an API selection guide to `README.md` and `bindings/python/PYTHON_README.md`, and showcase `AdaptiveGuard` plus `http_rate_limit_guard.py` upfront on the PyPI package description.
- Remove two redundant `Into::into` error conversions in `bindings/python/src/audit.rs` to satisfy `clippy::useless_conversion` under Rust 1.100+.

## [1.2.0] - 2026-12-01

### Added
- Add end-to-end Python HTTP 429 rate-limit guardrail example (`examples/python/http_rate_limit_guard.py`) comparing `Shadow` vs `Active` `AdaptiveSession` against a live local `ThreadingHTTPServer`, with measured report in `reports/http-rate-limit-guard-2026-12-01.md`.
- Add high-level `AdaptiveGuard` Python class (`keep`/`shadow`/`active`, `propose_and_apply`, `record_outcome`, `record_unknown`, `recommend_recovery`, `stats`) returning native Python `dict`s with PEP 561 `.pyi` stubs.

### Changed
- Gate the optional `fs2` dependency behind the `std` feature in `Cargo.toml` to eliminate the `unused dependency` warning in `--no-default-features` (`no_std`) builds.
- Add an above-the-fold 5-minute Python/Rust quickstart to `README.md`.

## [1.1.0] - 2026-12-01

### Added
- Add optional `sqlite-bundled` Cargo feature (`sqlite` + `rusqlite/bundled`) so consumers can enable `SqliteStateStore` without requiring system SQLite >= 3.54.0 headers.

### Changed
- Modularize `src/api.rs` into `src/api/{mod,metrics,trajectory,journal,closed_loop}.rs` while preserving all public `crate::api::*` re-exports and `no_std` compatibility.
- Modularize `src/task.rs` into `src/task/{mod,types,stats,bandit,benchmarks,closed_loop_bench}.rs` while preserving all public `crate::task::*` re-exports.

## [1.0.0] - 2026-12-01

### Packaging
- Synchronize the Rust crate, Python binding crate, and both locked package metadata records to `1.0.0`.
- Keep the Python package version dynamically sourced from `bindings/python/Cargo.toml` and retain `requires-python >=3.10`.

### Compatibility
- Preserve the schema v7 persistence baseline and the Adaptive Kernel Protocol v1 compatibility surface for the 1.0.0 stable release.

## [0.17.1] - 2026-11-30

### Added
- Add `omega-kernel adaptive-eval [--json]` CLI subcommand to run the preregistered Adaptive Kernel Protocol v1 Phase 3 controlled evaluation directly from the CLI.

### Changed
- Modularize `src/main.rs` into `src/cli/{mod,args,helpers}.rs` with unit tests and extract `task::tests` from `src/task.rs` into `src/task_tests.rs`.
- Synchronize `README.md`, `bindings/python/PYTHON_README.md`, `ARCHITECTURE.md`, `ROADMAP.md`, `docs/PRODUCT.md`, MSRV notes, Memory Bank, and historical release links to `v0.17.x` and `schema v7` (#237).

## [0.17.0] - 2026-11-30

### Added
- Implement Adaptive Kernel Protocol v1 Phase 3 (`src/adaptive/eval.rs`, `examples/adaptive_v1_eval.rs`, `tests/adaptive_v1_eval.rs`, and `reports/adaptive-v1-eval-2026-11-30.md`): preregistered 30+30 paired-seed `Shadow` vs `Active` controlled evaluation on a bounded service-gateway workload.
- Complete Adaptive Kernel Protocol v1 Phase 4 stabilization review (`docs/ADAPTIVE_V1_STABILIZATION_REVIEW.md`): promote protocol contract to Stable v1 while keeping the crate and Python package in `0.x`.

## [0.16.0] - 2026-11-30

### Added
- Implement Adaptive Kernel Protocol v1 Phase 0 (`src/adaptive/types.rs`, `src/adaptive/state.rs`, `no_std`-compatible) and bind all 12 cases from `docs/adaptive-v1-conformance.json` into `tests/adaptive_v1_conformance.rs`.
- Implement Adaptive Kernel Protocol v1 Phase 1 (`DurableAdaptiveSession` in `src/adaptive/session.rs`, `AdaptivePersistedState`, and `KernelSnapshot` schema `v6 -> v7` migration) with cross-restart, fault-injection, and legacy-migration tests (`tests/adaptive_v1_shadow_persistence.rs`).
- Implement Adaptive Kernel Protocol v1 Phase 2 (`DurableAdaptiveSession::open_active`, `recommend_recovery`, PyO3 `AdaptiveSession` + PEP 561 `.pyi` stubs, and reference Rust/Python hosts `examples/adaptive_v1_host.rs` and `examples/python/adaptive_v1_host.py`).

### Changed
- Relax exact `=` dependency pins in root `Cargo.toml` (`uuid`, `clap`, `chacha20poly1305`, `rusqlite`) to SemVer caret ranges to avoid downstream resolution conflicts while keeping `Cargo.lock` unchanged.
- Extract the 1,207-line `api::tests` unit-test suite from `src/api.rs` into `src/api_tests.rs` and remove unused `.cloudbase/` debug scaffolding.

## [0.15.2] - 2026-11-30

### Fixed
- Include `omega_cognitive_kernel_python.pyi` and `py.typed` at the sdist root via `[tool.maturin] include` in `bindings/python/pyproject.toml` so wheels built from PyPI source distributions retain PEP 561 typing files (#227).

## [0.15.1] - 2026-11-30

### Added
- Forward external telemetry outcomes to L2 consequence feedback in `api` (#222).
- Add closed-loop multi-parameter comparison benchmark (#220).

### Changed
- Bump `chacha20poly1305` to `0.11.0` and migrate vault `XNonce` handling (#224).
- Bump optional `rfd` GUI dependency from `0.15.4` to `0.16.1` (#217).
- Clean up unused `Cargo.toml` fields and sync `ROADMAP.md` (#216).

### Fixed
- Include `benches/**/*` in root `Cargo.toml` `include` list so `maturin sdist` and PyPI source-distribution builds resolve `[[bench]] name = "core_bench"` cleanly (#225).
- Point `Cargo.toml` `documentation` metadata to `https://docs.rs/omega-cognitive-kernel` and align `ROADMAP.md` Phase 0 PyPI release status (#225).

## [0.15.0] - 2026-11-30

### Security
- Fix [RUSTSEC-2026-0459](https://rustsec.org/advisories/RUSTSEC-2026-0459) by upgrading the optional SQLite integration to `rusqlite 0.43.0` / `libsqlite3-sys 0.40.0`, removing its global audit ignore, and raising the Rust MSRV from 1.74 to 1.89 (#201).

### Added
- Add optional `sqlite` feature with `SqliteStateStore` for SQLite-backed state persistence (#181).
- Add Python PEP 561 type stubs and in-memory backend support (#183).
- Add Criterion microbenchmarks (`benches/core_bench.rs`) and complete non-test `unwrap()`/`expect()` audit (#180).
- Add `KernelMetricsSnapshot` and structured observability support (#186).
- Add `AsyncStateStore` and root re-exports with SQLite concurrency hardening (#188, #189).
- Add Python `ClosedLoopSession` context manager support (#185).
- Add the `wasm32-unknown-unknown` CI gate, embedded/WASM guide, and bounded-memory coverage (#193).
- Expose Python `Kernel.metrics_snapshot()` and `Kernel` context-manager support (#194).
- Add Prometheus text exposition and deterministic L1/L2 and SQLite restart soak coverage (#195).
- Add optional CLI SQLite storage through `--store sqlite://<path>` (#196).
- Document Python PEP 561 type-checking support and update documentation guides (#198).
-   Add `dependabot.yml`, `deny.toml` with `cargo-deny` supply-chain CI gate, and scheduled 10k-step soak stress testing (#200).

### Changed
- Encapsulate `Kernel` fields behind accessors, implement `Debug`, and add `#[non_exhaustive]` to `TrajectoryReplaySummary` and `TrajectoryReplayRow` (#169, #170, #176).
- Replace `chrono::DateTime` public exposure with `UtcTimestamp`, narrow internal `pub mod` surface, and add `doc_cfg` annotations (#171, #172).
- Enable `missing_docs` auditing, add runnable doctests, and expand API contract tests (#182).
- Mark v0.14.0 Phases 1–3 complete and add the v0.15.0 dependency, supply-chain, and documentation plan.
- Archive superseded API/freeze/roadmap snapshots under `docs/archive/` and repair Markdown references. (#197)
- Remove unused `async-std` dependency, move `tracing-subscriber` to `dev-dependencies`, and split out an independent `cli` feature (#199).
- Document the Rust `1.95` minimum for the optional eframe `0.37` GUI feature and validate it separately; retain the core and non-GUI Rust `1.89` target.

### Correctness / safety
- Harden SSRF guards, L2 gating, non-finite number handling, step saturation, audit shim clamping, and Python 3.10+ compatibility checks (#173–#179).
- Add untrusted-input and `v0.10.0` snapshot compatibility tests plus `core_bench` CI smoke verification (#187).
- Add Rust 1.74 `thumbv7em` bare-metal `no_std` CI gate and compilation/compatibility fixes (#190, #191).
## [0.11.0] - 2026-11-29

### Added
- Wire pluggable `Box<dyn StateStore>` into `Kernel` (defaulting to `FileStateStore`) with `Kernel::open_with_store(...)` and `ClosedLoopSession` persistence routing (#153).
- Enforce `#![forbid(unsafe_code)]` and add non-panicking `try_into_inner` (#156).

### Changed
- Apply `#[non_exhaustive]` to evolving public enums and output structs (`AuditEvent`, `ControlDirective`, `L2PriorPayload`, `RulePatchPayload`, `LoopPreset`, `L1RuntimeGate`) and couple `PolicySchema` step-size damping with L2 stability (`alpha` / `lyapunov_potential`) (#155).

### Persistence / safety
- Bound audit-log, trajectory-replay, and snapshot input reads (64 MiB files, 1 MiB JSONL lines, and one million records/collection entries) and fail closed when limits are exceeded. Ordinary existing records and snapshot schemas remain unchanged.

- Pin maturin and manylinux build images in Python CI/release workflows. Build the Python sdist reproducibly from a clean source archive, compare repeated builds, and install/test it across the supported CPython 3.10–3.15 matrix before PyPI publication.

### Rust API compatibility
- Replace public `hashbrown::HashMap` exposure with `alloc::collections::BTreeMap`, including adapter contracts and public runtime, persistence, and L2 map fields. This is a Rust source-level type change for integrators; serialized snapshot fields and schema version remain unchanged.

### Correctness / safety
- Ignore CAS updates whose prediction-error mean is non-finite, preserving all existing learning state; valid updates and the public `update` signature are unchanged.
- Reject weight-history squashes that would overflow finite values, preserving the original payload on failure.
- Report actual before/after prediction-error metrics for Python `Kernel.step`; expose the remaining L2 status and trajectory replay row data in the Python bindings.
- Reject weights payload versions newer than the supported schema during migration, avoiding destructive downgrade and loss of future-version data.
- Prevent discounted bandit-history rounding from assigning a sample to an arm with no prior observations or increasing an arm's previous sample count.

### Persistence / safety
- Bound each audit JSONL file to 64 MiB by default, with Rust and Python per-kernel overrides and a ToolGate override. Oversized appends now fail before writing, preserving all earlier records; existing oversized files remain readable, and audit failures propagate instead of being silently ignored.

### Testing
- Add `benchmark-l2-gain`, a preregistered four-scenario L1/L2 factorial matrix with independent discovery/validation seed sets, explicit execution and safety gates, deterministic replay tests, and CI smoke artifacts. The completed 960-run matrix did not demonstrate a reproducible L2 reward gain; no production control defaults changed.

### Reliability
- Bound trajectory JSONL growth to 64 MiB by default, with a per-kernel Rust/Python override and serialized local appends. Oversized appends fail closed without truncating history; existing logs remain replayable.
### Python API compatibility
- Preserve `ExternalStep`, `ExternalRollback`, and `ExternalStepDuplicate` audit records when reading JSONL through the Python bindings.

## [0.10.0] - 2026-11-28

### Added
- Bounded multi-parameter policy engine (`PatchDirection`, `ParameterSpec`, `PolicySchema`, `KernelConfig::with_policy_schema`) backed by `BTreeMap` with zero `0.x` crate exposure, structured `ParamPatch` deltas on `RulePatchPayload`, `ControlDirective::active_params`, and cross-process parameter persistence/rollback in `ExternalLoopState` (`#147`).
- Optional `policy_schema_json` argument on Python `ClosedLoopSession.from_preset`, multi-parameter `examples/python/llm_agent_guard.py` (`temperature`, `max_concurrency`, `retry_backoff_ms`), and Python cross-restart rollback regression tests (`#148`).
- Pluggable `StateStore: Send + Sync` persistence trait with `FileStateStore` and `MemoryStateStore` implementations in `src/persist.rs` (`#149`).

### Changed
- Unified `ClosedLoopSession::Error` from `String` to `OmegaError` across core API, CLI, examples, and PyO3 bindings (`#148`).

### Fixed
- Fail closed when external-loop audit or checkpoint persistence fails, and reject snapshot-only custom StateStore backends for external telemetry until they provide coherent audit/checkpoint persistence.
- Loaded persisted disk state via `Kernel::open` instead of `Kernel::with_state_path` inside Python `ClosedLoopSession.from_preset` so cross-process restarts restore `ExternalLoopState` (`#148`).

 ## [0.9.0] - 2026-11-28

### Added
- Runnable real-world external control-plane integration examples for Python (`examples/python/llm_agent_guard.py`, `examples/python/service_policy_adapter.py`) and Rust (`examples/external_control_plane.rs`) (`#141`).
- 7-mode closed-loop benchmark protocol & preset selection guide in `reports/loop-presets-benchmark-2026-11-28.md`, `README.md`, and `bindings/python/README.md` (`#142`).
- Real `CheckpointStore` snapshot backing for external active patches when `autosave && auto_checkpoint_on_patch` is enabled, persisting `last_checkpoint_uuid` in `ExternalLoopState` and surfacing `checkpoint_uuid` / `rollback_checkpoint_uuid` in `ControlDirective` across both Rust and PyO3 bindings (`#143`).

## [0.8.0] - 2026-11-28

### Added
- Cross-process persistence for external closed-loop sessions via `schema v6`-compatible `ExternalLoopState` on `KernelSnapshot`, serializable `CooldownTracker`, and structured `AuditEvent::{ExternalStep, ExternalRollback, ExternalStepDuplicate}` events (`#131`).
- `--no-save` flag on `omega-kernel step-external` for stateless dry-runs (`#131`).
- Real `L2MetaLayer` engine bridge (`OmegaOrchestrator::step_l2_from_telemetry`) populating `kl_prior_bias`, `in_fixed_point`, `lyapunov_potential`, `lyapunov_veto`, `alpha`, `beta`, and `selected_expert` in `L2PriorPayload` across both Rust and PyO3 bindings (`#133`).
- 7-mode closed-loop benchmark suite (`run_closed_loop_matrix_benchmark` and `omega-kernel benchmark-loops --scenario steady|shift|noisy --steps N [--json]`) (`#135`).
- Boundary hardening and long-horizon stress tests covering `CooldownTracker` saturation caps, out-of-order `StepTelemetry` bursts, and 180-step noisy external loops (`#137`).
- Manual GitHub Actions helpers `Auto Format (rustfmt)` (`#132`) and `Bump Release Version` (`#134`).

### Fixed
- Rejected non-finite (`NaN` / `±inf`) prediction errors and risk values in `CooldownTracker::can_patch` (`#137`).
  
## [0.7.1] - 2026-11-28

### Documentation & Packaging
- Aligned PyPI long description (`bindings/python/README.md`) with current `v0.7.x` bindings, documenting `ClosedLoopSession` and all 7 `LoopPreset` modes (`#128`).
- Unified package `description` and added `[project.urls]` (`Homepage`, `Repository`, `Changelog`, `Issues`) across both root `pyproject.toml` and `bindings/python/pyproject.toml` (`#128`).
- Synchronized `README.md`, `docs/PRODUCT.md`, `ARCHITECTURE.md`, and `RELEASING.md` release checklist (`#128`).

## [0.7.0] - 2026-11-27

### Added
- `LayerSwitches`, `LoopPreset` (all 7 non-empty `(L0, L1, L2)` closed-loop modes), `LoopMode`, `L1RuntimeGate`, `KernelConfig::with_loop_preset`, and `KernelConfig::effective_switches` for backward-compatible layer routing (`#121`, `#122`).
- External telemetry feedback contract (`StepTelemetry`, `ExternalOutcome`, `ControlDirective`, `RulePatchPayload`, `L2PriorPayload`, `ClosedLoopKernel`) and `ClosedLoopSession` supporting both internal `L0` and external `L0`-off closed loops (`#121`, `#122`).
- `no_std`-compatible `CooldownTracker` with exponential rollback backoff and improvement reset to prevent patch/rollback oscillation when `L2` is disabled (`#122`).
- End-to-end 7-mode closed-loop integration test matrix in `tests/closed_loop_matrix.rs` (`#123`).
- `omega-kernel` CLI global `--preset` flag and `step-external` subcommand (`#124`).
- Python (PyO3) `ClosedLoopSession` binding (`from_preset`, `switches_json`, `step_internal_json`, `step_external_json`) with regression tests in `test_python_bindings.py` (`#125`).

## [0.6.1] — 2026-11-27

### CI / release
- Replace the removed maturin `--universal2` flag with `--target universal2-apple-darwin` and install both macOS Rust targets in the PyPI release workflow. Preserve the complete Linux, Windows, and macOS wheel build, native install/test, and publication gates.

## [0.6.0] — 2026-11-27

### Highlights
- **Generic decision pipeline**: `Kernel<O, D, E>` now supports custom `DecisionMaker` implementations in addition to observer and executor adapters. Added the `BanditKernel` alias and `Kernel::with_bandit_ucb(path)` for UCB-based bandit tasks.
- **L2 enabled by default**: new kernels and missing `[l2]` configuration enable bounded interventions. Legacy snapshots without an explicit L2 permission migrate with L2 disabled. The UCB treatment shows a small positive benchmark delta, while evidence across broader tasks and seed ranges remains necessary before drawing broad effectiveness conclusions.
- **Measurable nonstationary bandit delta**: the UCB-based treatment reports positive mean-reward and best-arm-rate deltas over the constrained-decision, L2-disabled baseline. This compares different decision policies, so it does not isolate the effect of L2 modulation or establish production effectiveness.
- **Schema evolution and fail-closed persistence**: safety, rollback, and deterministic replay state survives restarts through schema v6; durable audit, trajectory, and autosave failures propagate through `Kernel::step` instead of being silently discarded.
- **`BodyBus` and supporting primitives**: add `no_std` sensor/actuator channels with unauthorized writes disabled, a hybrid world predictor, and weight export, verification, migration, and delta-history utilities.

### Correctness / safety
- **L1 safety controls**: add Shadow dry-run validation, L1/L2 write mutual-exclusion arbitration, and automatic rollback after worsening patch consequences. Return the restored `RuleEffect` in `StepResult.l1.rollback_effect` only for an actual rollback. L1 self-modification remains disabled by default; `CodeSandbox` performs static validation rather than executing patch code.
- Make async observer/executor adapters reusable across calls, propagate async logging and tool-audit failures, and bound HTTP observation bodies at 1 MiB for both sync and async readers.
- Record L1 rejection only for actual validation failures, preserve `PatchAccepted` when automatic checkpoints are disabled, and resolve CLI configuration/state paths before opening a snapshot.
- Fail closed on malformed restored arm/expert indices and corrupt checkpoint metadata; make effect sanitization non-finite-safe and zero-capacity case memories bounded.
- Make prioritized case replay deterministic across kernels, threads, and repeated runs. Schema v6 persists each memory's replay cursor; legacy snapshots migrate without granting L2 permissions.
- Add opt-in spectral-control experiments, non-mutating L0 dry-runs, per-step signal and execution diagnostics, paired bootstrap intervals, and documented acceptance criteria. Spectral intervention remains disabled by default; the preregistered discovery and independent validation runs did not demonstrate improvement, so this route is stopped without further parameter tuning.
- Make benchmark reports byte-replayable with key-sorted aggregation/serialization and local replay cursors. Keep wall-clock patch metadata out of fixed-point control scoring.
- Return path/line/byte-offset errors for malformed audit records in Rust and Python; retain incomplete trailing records for subsequent polling.
- Add per-seed paired L2 benchmark reports with descriptive 95% intervals so non-intervention differences cannot be mistaken for demonstrated L0 influence. Isolate task/tool-gate/audit-panel test state and benchmark sidecars in per-run directories.
- Attribute L2 feedback and benchmark rewards to the policy that actually changed the executed L0 decision, retain KEEP_L0 selection propensities, consume each committed snapshot once, and preserve queued policy state across restart without injecting it during snapshot restoration. Add per-expert applied/not-applied evidence; spectral cognitive-realm output remains observational and does not grant execution permission.
- **Fail-closed persistence**: `Kernel::step` now propagates audit-append, trajectory-write, and autosave failures instead of silently ignoring them (`let _ = ...`). A step can no longer report success while the audit trail or saved state dropped the transition. In-process event hooks fire only after a successful audit append.
- **Pre-patch checkpoint decoupled from `PatchAccepted`**: a failure to save the optional pre-patch rollback checkpoint no longer suppresses the primary `PatchAccepted` audit event.
- **Schema evolution**: schema v2 introduced persistence for L1 enablement, patch cooldown, and the pre-commit L2 rollback effect, with safe migration from v0/v1. The release now uses schema v6, adding deterministic case replay, resident L2 state, and safe legacy defaults.
- **L2 default enabled**: new kernels and missing `[l2]` configuration enable bounded `RuleEffect` modulation; callers can use `Kernel::set_l2_enabled(false)` for monitoring-only baselines. Legacy snapshots without an explicit L2 permission still migrate with L2 disabled.

### Privacy / persistence
- Add opt-in `[privacy].redact_user_content` for known user goals, task names, and checkpoint labels written by the kernel; retain legacy defaults and schema compatibility.
- Create new Unix persistence directories with owner-only `0700` and files with owner-only `0600`; document existing-file behavior and Windows ACL inheritance.
- Document persistence paths, default recording scope, redaction limits, and cleanup of historical append-only logs.

### Maintenance
- Honor explicit `--state` and configuration paths in `demo`, isolate the default demo's sidecar files, and add an end-to-end demo/status/audit regression test.
- Make quick-start Cargo commands select `omega-kernel` explicitly and make weekly report generation fail on runtime errors or inconsistent step counts.
- Save snapshots through a synced same-directory temporary file and atomic rename; failed replacement preserves the previous state and cleans up temporary files.
- Bound HTTP tool response reads before constructing previews and document the host's URL/SSRF policy responsibility.
- Expose benchmark action diversity, switching, and post-commit action/arm changes; report measured treatment deltas rather than treating commits as success.
- Align current source version, installation tags, and Python documentation; distinguish source versions from Git tags and registry availability.
- Use one dynamic Python package version sourced from `bindings/python/Cargo.toml`.
- Replace the print-based Python test script with isolated pytest integration tests and add Python tests to CI.
- Remove tracked backup/build artifacts and ignore future backup files.
- Fix the audit-panel test module syntax that prevented the default Rust test suite from compiling.
- Persist CLI rollback results and record manual checkpoints and rollbacks in the audit log; add end-to-end checkpoint/rollback integration coverage and map invalid Python snapshot JSON to `ValueError`.
- Test isolation: API tests that exercise audit/checkpoint sidecar files now use a unique temporary subdirectory so the shared `<parent>/audit.jsonl` and `<parent>/checkpoints/` paths cannot leak between tests.

### CI / release
- Add the `lychee` offline Markdown link-check workflow and run `cargo test --doc --locked` for README doctests in CI.
- Build and test Python wheels across CPython 3.10–3.15. `release-pypi.yml` is split into build → test → publish: macOS (universal2) wheels and an sdist are added, every wheel is installed and `pytest`-tested on its native platform/version before publication, and publication is gated on those tests passing (Trusted Publishing via the `release` environment).

### Python support
- Officially support CPython 3.10–3.15, retaining `requires-python >=3.10`; update package classifiers, user/release documentation, standard CI, native wheel tests, and Linux/Windows/macOS PyPI wheel build/test matrices.

### Documentation and examples
- Add `examples/l1_probe.rs` to exercise L1 Shadow zero-perturbation, controlled L1/L2 write arbitration, and the automatic-rollback window through the public API. The probe validates the actual arbitration flag, isolates immediate versus expired rollback feedback, and exits nonzero on failed checks.
- Synchronize Vault documentation with XChaCha20-Poly1305 v2 encryption, CSPRNG-generated 24-byte nonces, and read-only legacy-v1 migration.
- Add the `benchmark-l1l2` four-arm factorial experiment with paired L1/L2 main-effect, joint, and interaction contrasts, common environment randomness, raw/adjusted reward metrics, and independent seed validation. The completed matrix did not demonstrate reproducible positive gains; production gate defaults are unchanged.
- Document the two independent self-modification gates in `ARCHITECTURE.md`: `self_modify_enabled` gates **L1 patch commits only** (default `false`); L2 `RuleEffect` modulation is an independent channel governed by `l2.enabled` (default `true`) and still runs when self-modify is off. Locked by `api::tests::l2_modulates_effect_even_when_self_modify_disabled`.
- Align schema-v6 migration, executable source-installation guidance, and independent L1/L2 defaults with the current runtime. Document L2 `L2Policy` execution attribution separately from commits and no-op proposals.
- Regenerate spectral benchmark checksums for the pre-action dry-run implementation, distinguish historical evidence from current verification, and mark the incomplete component-ablation series explicitly.
- Keep the drop-inbox example state in a configurable persistent directory, resume it on later runs, and document loading that exact state file in the dashboard.
- Sync `README.md`, `docs/archive/API_0.6.md`, `examples/README.md`, architecture, closed-loop, and release documentation with current commands, paths, APIs, safety defaults, and repository layout.
- `RELEASING.md` documents the PyPI build/test/publish pipeline and the one-time Trusted Publisher setup.
- Clarify version mapping in `README.md`: distinguish source package versions from Git tags and registry availability.
- Add `docs/TROUBLESHOOTING.md` with common issues and solutions for installation, runtime, configuration, performance, and Python-specific problems.

## [0.5.7] — 2026-11-17

### Async I/O (feature = "async")
- New `AsyncObserver` / `AsyncExecutor` traits with native tokio async I/O
- `AsyncObserverAdapter` / `AsyncExecutorAdapter` to wrap sync adapters on thread pool
- Concrete async adapters: `AsyncDirSnapshotObserver`, `AsyncFileObserver`, `AsyncHttpObserver` (reqwest/ureq), `AsyncLoggingExecutor`

### CI / Infrastructure
- **L2 Baseline Regression job**: nonstationary bandit benchmark (5 seeds) with JSON artifact upload for trend tracking
- Fixed `rfd` backend for Linux CI: `xdg-portal` + `tokio` (pure Rust, no GTK3 system deps)

### L1
- `PatchGenerator` now uses `high_error_streak` more aggressively (extra damping on long streaks) and includes streak + recent mean error in the audit `code` comment and `expected_effect` string.

### Audit / L2
- Added `AuditEvent::FixedPointEntered` and `FixedPointExited` (additive, tagged enum). Summary counters updated.
- `Kernel::step` now emits these events when L2 enters or exits the fixed-point regime.

## [0.5.6] — 2026-11-14

### Packaging
- `package.include` now ships `examples/**/*` (clears crates.io dry-run warnings)
- crates.io dry-run verified; intentional first publish target

No API or schema change vs 0.5.5.

## [0.5.5] — 2026-11-14

### CLI
- `status --json` — machine-readable `KernelStatus` for scripts and integrators

### Examples / docs
- `audit_http_shim` `GET /status` (read-only)
- `event_hook_poll` example; INTEGRATING / API docs aligned
- `NOTICE` + open-core posture; crates.io checklist in RELEASING.md / CRATES_IO.md

## [0.5.4] — 2026-11-14

### CLI
- `strategy-weight <name> <weight>` operator nudge
- `audit-poll --offset N` incremental audit via `poll_after`

### Dashboard
- Audit **Follow** / Poll once / Reset cursor (live stream)

## [0.5.3] — 2026-11-14

### Dashboard
- Strategy weight operator nudge (`+` / `−` / reset to 1.0)
- Multi-workspace switcher (open / new / recent state.json instances)

## [0.5.2] — 2026-11-14

### Events
- `KernelEvent`, `poll_after` / `byte_len`, `set_event_hook`

### Strategies
- `set_strategy_weight`

## [0.5.1] — 2026-11-14
- Dashboard Replay tab; required GUI release artifacts

## [0.5.0] — 2026-11-14
- Schema migrate + trajectory replay

## Earlier
- See tags 0.4.x–0.5.x
