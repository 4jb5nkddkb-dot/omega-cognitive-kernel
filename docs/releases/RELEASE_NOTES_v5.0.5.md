# Omega Cognitive Kernel v5.0.5

Released on 2026-12-23.

## Security & Reliability Hardening
- **Stored XSS Fix, Webhook `Debug` Redaction & Checkpoint `fsync` (`#532`)**: Fixed Stored XSS in `sandbox console`, redacted secret webhook keys from `Debug` formatting, and ensured checkpoints are `fsync`ed on write.
- **`init` Installer/Systemd Validation, Docker Fleet Audit & Atomic Writes (`#531`)**: Validated `init` installer/systemd inputs, hardened Docker fleet `audit_no_secret_leak`, enforced `0o600` + `sync_all()` on `atomic_write_json` / `private_fs::write_atomic`, and upgraded `TokenBook` to length-prefixed HMAC with pre-issue step rejection.
- **Fail-Closed `ParameterBound`, Bounded MCP Stdio & Prometheus Escaping (`#530`)**: Enforced fail-closed `ParameterBound` validation, capped MCP stdio reads at 4 MiB (`read_bounded_stdio_line`), and escaped `\r` in Prometheus labels.
- **L2 Prediction Error Fail-Closed & `TokenBook` Overflow Protection (`#525`)**: Ensured `predicted_residual` errors return `l2_prediction_error` and skip commit/certificate rather than defaulting to `0.0`; added `checked_add` TTL overflow checks in `TokenBook`; resolved review findings across `src/dual_brain.rs`, `src/error.rs`, `src/l2/`, and `src/safety/vault.rs`.
- **JSON-RPC Batch Policy & Runtime HTTP Hardening (`#529`)**: Closed JSON-RPC batch policy bypass and hardened path validation and runtime HTTP clients.
- **`mcp-view` Security Hardening & `chrono` → `jiff` Migration (`#526`)**: Added 5s timeouts, optional constant-time `OMEGA_MCP_VIEW_TOKEN` Bearer auth, full header reading, and `500` responses on summary errors; fixed `sandbox console` `public_exposure` check; migrated `chrono` to `jiff` (`RUSTSEC-2026-0543`).
- **MCP Auth/Transport, Sandbox Command Audit, HITL Secret & Snapshot `fsync` (`#528`)**: Hardened MCP auth/transport, sandbox command auditing, HITL secret handling, and snapshot durability.
- **Vault v3 KDF & Monotonic Lease Clock (`#527`)**: Upgraded Vault to v3 KDF with random salt, directory `fsync`, and monotonic lease clock.

## CI & Release Infrastructure (`#520`, `#521`, `#522`, `#524`)
- Consolidated 12 macOS PyPI wheel jobs into 1 runner and added `cargo package --locked --no-verify` to PR CI (`#520`).
- Switched macOS release jobs to `macos-15-intel` cross-compiling `aarch64-apple-darwin` and `universal2-apple-darwin` (`#521`).
- Scoped `aarch64-apple-darwin` to `build-macos-arm64` (`#522`) and removed duplicate `with:` block in `release.yml` (`#524`).
