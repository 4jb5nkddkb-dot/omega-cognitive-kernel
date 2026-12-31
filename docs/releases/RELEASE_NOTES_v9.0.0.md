# Omega Cognitive Kernel v9.0.0 — Semantic LSP Intelligence, Cross-Repo Memory Graph & Durable SQLite Audit

## Summary

`v9.0.0` marks a major intelligence and durability milestone for Omega Cognitive Kernel across three production PRs (`#609`, `#610`, `#611`) — adding a pure-Rust **Stdio LSP 3.17 Semantic Bridge**, a **Cross-Repository Long-Horizon Episodic Memory Graph (`CrossRepoMemoryGraph`)**, a **Tamper-Evident SHA-256 Fleet Audit Ledger (`FleetAuditLedger`)**, and a **WAL SQLite Fleet/Audit/Memory Store (`SqliteFleetAuditStore`)** across Rust, Dual CLI, Python `AgentRuntimeV9`, and Omega Studio `v9.0` — while preserving **zero new third-party dependencies**, `#![forbid(unsafe_code)]` across all four workspace crates, `0` non-test production `.rs` files `>= 1,000` LOC, `no_std`, WASM, Rust 1.89 MSRV (`msrv` & `bindings/python`), Rust 1.95 GUI MSRV (`std,gui`), zero plaintext secret persistence, and clean `cargo deny`.

## Highlights

### Phase 1 — Lightweight Stdio LSP 3.17 Semantic Bridge & ReAct Code-Intelligence (`#609`)
1. **Pure-Rust Zero-Dependency LSP 3.17 Client (`crates/omega-agent/src/lsp/{types,client,mod}.rs`):**
   - `Content-Length` framed JSON-RPC 2.0 over `stdin`/`stdout` with hard DoS bounds (`MAX_LSP_MESSAGE_BYTES = 2 MiB`, `MAX_LSP_RESULTS = 64`), per-RPC wall-clock deadlines via a dedicated reader thread, and leak-free RAII `Drop` shutdown + reap.
   - **Fail-Closed Security Invariants:** explicit allowlist (`rust-analyzer`, `basedpyright-langserver`, `pyright-langserver`, `pylsp`, `typescript-language-server`, `gopls`, `clangd`), shell & metacharacter rejection, ambient secret scrubbing (`env_clear()` + `ALLOWED_LSP_ENV_VARS`), and canonical repository confinement on every returned `file://` URI (blocking `..`, symlink escapes, and `.git/`).
   - **Auto-Detection & Transparent Fallback:** `detect_lsp_server_for_repo` probes `PATH` directly (no shell); `lsp_query_definition`, `lsp_query_references`, and `lsp_query_document_symbols` transparently fall back to Omega's static symbol index when no language server binary is installed on the host.
2. **ReAct Semantic Navigation Tools (`crates/omega-agent/src/runner/react/{mod,tools}.rs`):**
   - Exposes read-only `lsp_definition` and `lsp_references` tools (`[LSP]` / `[FALLBACK]` observations) plus optional `ReactFixOptions::lsp_server_override`, verified end-to-end against a live Python 3 LSP 3.17 stdio mock server (`crates/omega-agent/tests/v90_lsp_bridge_e2e.rs`).

### Phase 2 — Cross-Repository Long-Horizon Episodic Memory Graph (`#610`)
1. **Typed Persistent Knowledge Graph (`crates/omega-agent/src/memory/graph.rs`):**
   - Connects `Repository`, `Episode`, `Pattern`, and `FixRecipe` nodes via weighted directed edges (`OccurredIn`, `TriggeredPattern`, `ResolvedBy`, `AddressesPattern`, `TransferredTo`).
   - **2-Hop Hybrid Graph Recall (`recall_cross_repo`):** combines lexical overlap + `HashedNgramEmbedder` dense cosine similarity with 1-hop/2-hop graph propagation (`Pattern -> FixRecipe`, `Episode -> FixRecipe`), empirical confidence, and cross-repo transfer bonuses, returning human-readable `graph_hops` trails.
   - **Strict Prompt-Injection Fencing & DoS Bounds:** `render_fenced_recall_prompt` neutralizes control chars and closing `<OMEGA_CROSS_REPO_MEMORY_DATA>` tags; atomic write-rename `0o600` persistence enforces `MAX_MEMORY_GRAPH_NODES = 2_048`, `MAX_MEMORY_GRAPH_EDGES = 8_192`, `MAX_MEMORY_GRAPH_BYTES = 4 MiB`; includes `export_graphviz_dot()`.
2. **Automatic ReAct Recall & Learning (`crates/omega-agent/src/runner/react/mod.rs`, `tests/v90_memory_graph_e2e.rs`):**
   - Setting `ReactFixOptions::memory_graph_path` automatically injects fenced cross-repo fix recipes before Turn 1 and persists verified completions back into the shared graph.

### Phase 3 — Tamper-Evident SHA-256 Fleet Audit, WAL SQLite Backend, Dual CLI, Python `AgentRuntimeV9` & Studio `v9.0` (`#611`)
1. **SHA-256 Hash-Chained Fleet Audit Ledger (`crates/omega-agent/src/fleet/audit.rs`):**
   - `FleetAuditLedger` (`prev_hash -> entry_hash` from genesis) with `verify_fleet_audit_chain` fail-closed single-bit & sequence-deletion tamper detection and atomic `0o600` persistence (`MAX_FLEET_AUDIT_ENTRIES = 4_096`, `MAX_FLEET_AUDIT_BYTES = 4 MiB`).
2. **Durable WAL SQLite Fleet & Audit Backend (`src/persist/fleet_sqlite.rs`, `tests/v90_sqlite_fleet_audit.rs`):**
   - Reuses existing optional `rusqlite` under `sqlite` / `sqlite-bundled` (zero new dependencies) with SQLite `>= 3.54.0` enforcement, WAL journaling, `synchronous=FULL`, race-free `0o600` creation via `private_fs::open_options()`, and `IMMEDIATE` transactions persisting `fleet_jobs`, SHA-256 chained `fleet_audit_log`, and `CrossRepoMemoryGraph` snapshots. Verified in both SQLite CI jobs.
3. **Dual CLI, Python `AgentRuntimeV9` & Omega Studio `v9.0`:**
   - Dual CLI (`omega-agent` & `omega-kernel agent`): `lsp <probe|definition|references|symbols>`, `memory-graph <stats|record|recall|export-dot>`, and `fleet-audit <append|verify|list>`.
   - Python SDK (`bindings/python/src/agent_v9.rs` + PEP 561 `.pyi` + `test_agent_runtime_v9.py`): `AgentRuntimeV9` exposing `lsp_*`, `memory_graph_*`, and `fleet_audit_*` (21/21 v6–v9 pytest passing).
   - Omega Studio (`src/bin/omega_dashboard/studio/v9_intel.rs`): collapsible `v9.0 Semantic LSP, Cross-Repo Memory Graph & Audit Ledger` panel.
   - Adversarial `v9.0` security regression suite (`crates/omega-agent/tests/v90_security_regression.rs`) + deterministic concurrency hardening in `fleet/tests.rs`.

## Quick Try Commands

```bash
# 1. Probe host LSP server availability or run semantic definition/references lookup
omega-agent lsp probe --repo .
omega-agent lsp symbols --repo . --file crates/omega-agent/src/lsp/mod.rs

# 2. Record & recall cross-repository fix lessons and export Graphviz DOT
omega-agent memory-graph record --repo-id billing-svc --objective "Fix bps divisor" \
  --summary "Divide by 10000" --pattern bps_divisor --recipe "Divide basis points by 10000"
omega-agent memory-graph recall --query "bps_divisor" --target-repo checkout-svc
omega-agent memory-graph export-dot

# 3. Append & cryptographically verify the SHA-256 Fleet Audit Ledger
omega-agent fleet-audit append --kind job_completed --actor operator --detail "Verified fix" --job-id fix-1
omega-agent fleet-audit verify
```

## Verification

- `python3 scripts/check-release-version.py v9.0.0`
- `python3 scripts/test-dependency-audit-gate.py`, `test-python-release-workflow.py`, `test-workflow-security.py`, `test-install-script.py`
- `cargo fmt --all -- --check` & `rustfmt --edition 2021 --check bindings/python/src/*.rs`
- Non-test production `.rs` files `>= 1,000` LOC: **0**; new third-party dependencies: **0**
- `cargo check --locked -p omega-cognitive-core --no-default-features` & `--lib --no-default-features`
- `cargo clippy --locked` (`--workspace --all-targets`, `omega-agent --features http-llm`, `--features std,gui --bin omega-dashboard --all-targets`, `--features sqlite-bundled --tests`, `bindings/python`) `-D warnings`
- Cold `RUSTDOCFLAGS="-D rustdoc::broken-intra-doc-links" cargo doc --locked --workspace --no-deps`
- `cargo package --workspace --locked --no-verify --allow-dirty` (all 4 crates `9.0.0`)
- Full Rust tests (`omega-kernel`, `omega-cognitive-agent --features http-llm`, `omega-cognitive-cli`, `omega-dashboard`, `v90_sqlite_fleet_audit` under `sqlite` & `sqlite-bundled`) & Python `pytest` (`test_agent_runtime_v6.py`, `test_agent_runtime_v7.py`, `test_agent_runtime_v8.py`, `test_agent_runtime_v9.py` — 21/21 passed)
