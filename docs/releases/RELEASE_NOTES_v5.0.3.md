# Omega Cognitive Kernel `v5.0.3`

`v5.0.3` is a **packaging hotfix** adding `deploy/sandbox/**/*` to the published crate `include` list in `Cargo.toml` so `cargo publish` / `crates.io` builds include the embedded Docker sandbox assets introduced in `v5.0.2`, keeping GitHub Releases, crates.io, and PyPI fully aligned.

## Highlights

- **Complete Crate Packaging for Embedded Sandbox Assets:** Added `"deploy/sandbox/**/*"` to `Cargo.toml` `package.include` so `cargo install omega-cognitive-kernel` and crates.io verification compile `src/cli/sandbox/fleet.rs` cleanly with zero missing-file errors.
- Includes all `v5.0.2` safety-loop and standalone usability upgrades: unified default kill switch (`.omega-runtime/KILL_SWITCH`), end-to-end mobile HITL approval bridge (`ApprovalStore`), zero-clone embedded `sandbox build` Dockerfiles, and iOS Safari safe-area + 5-second auto-refresh toggle.

## Compatibility

- Fully backward-compatible with `v5.0.0`–`v5.0.2` (`V5ContractManifest` contracts unchanged).
