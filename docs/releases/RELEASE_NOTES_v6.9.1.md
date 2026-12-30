# Omega Cognitive Kernel v6.9.1

## Summary

`v6.9.1` is a focused reliability and desktop GUI polish patch release (`#592`) addressing five real-world issues uncovered during live Ubuntu testing of `Omega Studio v6.9.0` — while preserving zero new dependencies, `no_std`, WASM, Rust 1.89 MSRV (`msrv` & `bindings/python`), Rust 1.95 GUI MSRV (`std,gui`), `#![forbid(unsafe_code)]`, zero plaintext secret persistence, and clean `cargo deny`.

## Highlights

1. **Same-File `patches` + `diffs` Deduplication (`crates/omega-agent/src/runner/goal/mod.rs`):**
   - Explicitly instructs `--goal` Planner models to pick either `patches` (preferred for small edits) or `diffs` per file — never both for the same `relative_path`.
   - After fail-closed pre-flight validation of every patch and diff, skips redundant same-file `diffs` already mutated by `patches` (emitting `goal:dedup_diff`), preventing smaller local models from colliding with their own edits.
2. **Transitive LIFO Rollback on Failed Write Chains (`crates/omega-agent/src/executor/mod.rs`):**
   - When a later write node (e.g., `diff` after `patch_1`/`patch_2`) fails, `PlanExecutor` now unwinds both the failing node's checkpoint and all transitive upstream `Verified` `ReversibleWrite` checkpoints in strict LIFO order so the repository returns cleanly to its exact byte-for-byte baseline.
3. **Isolated-Branch Diff Fallback for HITL Review (`src/bin/omega_dashboard/diff_view.rs`):**
   - On brand-new isolated branches (`omega/fix-*`) with auto-committed fixes and no remote upstream `@{u}` yet, the `Git Diff` panel now falls back to `main..HEAD` / `master..HEAD` / `HEAD~1..HEAD` so reviewers always inspect the colored code diff before approving `git_push`.
4. **Persistent HITL Outcome Banner (`src/bin/omega_dashboard/agent_panel/{mod,ui}.rs`):**
   - Displays a clear dismissible green (Completed), amber (Denied / next HITL gate), or red (Failed / Halted with exact reason) banner after clicking `Approve & Resume` or `Deny`, surviving `reload()`.
5. **Cross-Platform Font-Safe GUI Icons (`src/bin/omega_dashboard/`):**
   - Replaced emoji and uncommon dingbats that rendered as missing-glyph `☒` tofu boxes on Linux/Ubuntu with universal font-safe symbols (`•`, `▶`, `✓`, `×`, `!`, `->`, `-`).

## Verification

- `python3 scripts/check-release-version.py v6.9.1`
- `python3 scripts/test-dependency-audit-gate.py`, `test-python-release-workflow.py`, `test-workflow-security.py`, `test-install-script.py`
- `cargo fmt --all -- --check` & `rustfmt --edition 2021 --check bindings/python/src/*.rs`
- `cargo check --locked -p omega-cognitive-core --no-default-features` & `--lib --no-default-features`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`, `std,gui`, `msrv`, and `bindings/python`
- `RUSTDOCFLAGS="-D rustdoc::broken-intra-doc-links" cargo doc --locked --workspace --no-deps`
- `cargo package --workspace --locked --no-verify --allow-dirty` (all 4 crates `6.9.1`)
- Full Rust tests (`omega-cognitive-agent --features http-llm` incl. 6/6 `v69_route_a_security_regression`, `omega-cognitive-cli` 7/7, `omega-dashboard` 21/21) & Python `pytest` (10/10)
