# Omega Cognitive Kernel `v3.2.1` Release Notes

**Release date:** 2026-12-12

## Highlights

`v3.2.1` is a reliability and deployment patch release on top of `v3.2.0`, bundling 20 post-release fixes across outbound MCP transport, LLM provider resilience, unattended 7x24 daemon operations, and zero-toolchain Linux installation.

### What's New & Fixed

- **Outbound MCP Handshake, Auto-Discovery & Keepalive (`#398`, `#406`, `#412`):** `StdioMcpTransport` now executes the MCP `initialize` -> `notifications/initialized` handshake, auto-discovers tools via `tools/list` when omitted, and reuses persistent child sessions across calls with a `2 MiB` bounded read and automatic single respawn on broken pipe/EOF.
- **LLM Provider Resilience (`#396`, `#412`):** `OpenAiCompatibleProvider` fixes multi-turn `tool_calls` serialization (`content: null`), adds environment-variable API key fallback, and retries `429`/`5xx`/transient transport errors with bounded exponential backoff while failing fast on non-transient `4xx` responses.
- **One-Line Linux `x86_64` Installer (`#410`):** Added `scripts/install.sh` to install `omega-kernel`, `omega-audit-panel`, and `omega-dashboard` directly from GitHub Release tarballs without Rust/Cargo installed locally.
- **Unattended 7x24 Daemon & Ubuntu Hardening (`#383`–`#392`, `#406`):** Fixed `--daemon-config` in systemd units, wired `SelfModel` risk tightening and Python `self_model()` API, added `daemon.lock` liveness probing, bounded queue/approval growth, auto-provisioned `OMEGA_STATE_KEY` in `install-ubuntu.sh`, and hardened Cron/FileWatch/Webhook sensors.
- **Codebase Modularization & Test Stability (`#402`, `#412`):** Split oversized runtime/CLI files into clean submodules and eliminated the `audit.rs` timestamp-formatting boundary test flake.
