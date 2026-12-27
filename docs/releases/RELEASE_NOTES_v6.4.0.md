# Omega Cognitive Kernel v6.4.0

## Summary

`v6.4.0` delivers the complete **3-phase `Omega Studio` desktop GUI redesign** for `omega-dashboard` (`#559`, `#560`, `#561`) — keeping pure Rust `eframe`/`egui` 0.38 with zero Electron bloat — transforming the operator dashboard into a full visual workstation for the `v6` Bounded Autonomous Agent (one-click repo-fix launcher, embedded colored `git diff` reviewer, PlanGraph node inspector, non-blocking async HITL Approve & Resume, hybrid `Memory & Alaya Skills` search/revocation/consolidation, and strictly non-secret preferences persistence), while upgrading `rfd` to `0.18` to eliminate `RUSTSEC-2026-0724` (`zbus 5.19.0`) and 34 transitive crates.

## Highlights

### 1. Phase 1 — Omega Studio Sidebar Shell & One-Click Repo-Fix Launcher (`#559`)
- **Unified Dark Design System (`src/bin/omega_dashboard/theme.rs`, `src/bin/omega_dashboard.rs`):** Introduced dark studio design tokens, CJK font loading, metric/status card primitives, and left sidebar navigation (`Agent Studio` default landing screen, `Plan & HITL` with live `[N]` waiting badge, `Memory & Skills`, consolidated `Kernel Lab (Sim)` housing legacy `Overview | Run Sim | Audit | Replay | Strategies`, and `Settings`).
- **One-Click `Agent Studio` (`src/bin/omega_dashboard/studio.rs`):**
  - Local Git repository selector with automatic branch, dirty-file count, project-type, and allowlisted `--test-cmd` detection (`cargo test`, `pytest`, `python3 -B -m unittest`, `npm test`, `go test ./...`).
  - Provider presets for `Ollama (Local)`, `OpenAI`, `Anthropic (Claude)`, `Google Gemini`, and `Custom OpenAI-Compatible`, with live env-var API key detection pills (never reading or persisting secrets).
  - Defaults `plan_state.json` and `memory.json` outside the target repository (`<temp_dir>/omega-studio/<repo>/`) so GUI runs never dirty `git status`.
  - Runs `run_repo_fix_goal` on a background thread via `mpsc::channel` with live spinner/elapsed timer and automatically syncs & switches to `Plan & HITL` when paused for HITL approval.
- **Security Dependency Cleanup (`Cargo.toml`, `Cargo.lock`):** Upgraded `rfd` from `0.16` to `0.18` (`features = ["xdg-portal"]`, pure-Rust portal client with `pollster`), removing `ashpd`, `zbus 5.19.0` (`RUSTSEC-2026-0724`), `zvariant`, and `zbus_names` completely (34 transitive crates removed; `cargo deny` clean with zero advisories and zero unmaintained warnings).

### 2. Phase 2 — Embedded Colored Git Diff Reviewer, Node Inspector & Async HITL (`#560`)
- **Embedded Colored `git diff` Viewer (`src/bin/omega_dashboard/diff_view.rs`):**
  - Collects staged & unstaged tracked changes (`git diff HEAD --unified=3 --find-renames`), bounded inline previews of newly created untracked files (64 KiB & binary-file guards), and automatically falls back to unpushed commit diffs (`@{u}..HEAD`) when the working tree is clean so operators always audit exact code changes before approving `git_push`.
  - Renders file filter chips (`[M]`/`[A]`/`[D]`/`[R]`/`[?]`), `+N / -M` counters, and color-tinted diff rows.
- **Split PlanGraph DAG & Node Detail Inspector (`src/bin/omega_dashboard/agent_panel.rs`):**
  - Two-column layout pairing clickable PlanGraph DAG cards on the left (auto-selecting `WaitingApproval`/`Failed` nodes) with a tabbed right pane (`Git Diff`, `Node Inspector`, `Log & ASCII`).
  - `Node Inspector` displays pretty-printed JSON action payloads, expected postconditions, clickable upstream dependency chips, rollback checkpoint UUIDs, allowed `WorldState` mutated keys, `StatePredicate` JSON, and node-filtered trace events.
- **Non-Blocking Async Approve & Resume:** Spawns `resume_repo_fix_hitl` on a background worker (`omega-hitl-resume`) with live spinner, elapsed timer, double-click prevention, and cross-section polling (`◈ Plan & HITL (resuming)` sidebar badge).

### 3. Phase 3 — Memory & Alaya Skills Inspector, Recent Repos & Non-Secret Preferences (`#561`)
- **`Memory & Skills` Inspector (`src/bin/omega_dashboard/memory_panel.rs`):**
  - Live BM25 + dense-vector RRF hybrid search (`HybridMemoryStore::search_hybrid`) with category filter pills (`All`, `Episodic`, `Semantic`, `Procedural`, `Negative`) and fused score breakdowns (`RRF`, `bm25`, `vec`).
  - Alaya v6 `ParameterizedSkill` tab displaying SHA-256 verification state, parameter specs, replay counts, and one-click fail-closed **Revoke** (persisted atomically).
  - `NegativeConstraint` viewer and one-click **⚡ Consolidate** (`consolidate_memory_file`).
- **Non-Secret Preferences Persistence (`src/bin/omega_dashboard/prefs.rs`, `src/bin/omega_dashboard/studio.rs`, `src/bin/omega_dashboard.rs`):**
  - Atomically saves strictly non-secret UI preferences (`recent_repos` deduplicated max 8, provider preset, model, sanitized base URL, env-var *name*, autonomy level, last artifact paths) with `0o600` permissions on Unix.
  - Strips URL `user:pass@`, `?query`, and `#fragment`, and rejects non-POSIX env-var strings so raw API keys can never be persisted to disk.
  - Surfaces clickable **Recent** repo quick-pick chips in `Agent Studio` and Save/Clear preference controls in **Settings**.

## Verification

- `python3 scripts/check-release-version.py v6.4.0`
- `python3 scripts/test-dependency-audit-gate.py` & `cargo deny --manifest-path ./Cargo.toml --all-features --locked check -W unmaintained` & `cargo deny --manifest-path ./bindings/python/Cargo.toml --all-features --locked check -W unmaintained`
- `python3 scripts/test-python-release-workflow.py` & `python3 scripts/test-workflow-security.py` & `python3 scripts/test-install-script.py`
- `cargo fmt --all -- --check` & `rustfmt --edition 2021 --check src/bin/omega_dashboard/*.rs`
- `cargo check --locked -p omega-cognitive-core --no-default-features` & `cargo check --locked --lib --no-default-features`
- `cargo clippy --locked --workspace --all-targets -- -D warnings` & `cargo clippy --locked --no-default-features --features std,gui --bin omega-dashboard --tests -- -D warnings` & `cargo clippy --locked --all-targets --no-default-features --features msrv -- -D warnings`
- `RUSTDOCFLAGS="-D rustdoc::broken-intra-doc-links" cargo doc --locked --workspace --no-deps`
- `cargo package --workspace --locked --no-verify --allow-dirty`
- `cargo test --locked --no-default-features --features std,gui --bin omega-dashboard` (11/11), `cargo test --locked -p omega-cognitive-agent --features http-llm`, `cargo test --doc --locked --workspace`, and `python3 scripts/test-benchmark-repo-fix.py -v`
