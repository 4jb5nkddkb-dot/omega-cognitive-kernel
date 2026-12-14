# Release Notes — `v4.1.1` (2026-12-13)

Security and pre-hardware hardening patch release covering both active tracks in [`POSITIONING.md`](../../POSITIONING.md): Track A (MCP safety proxy for coding agents) and Track B (live dual-brain browser + local Ollama loop).

## Highlights

### Track B — Live Browser CDP, Local Ollama & Alaya Macro Hardening (`#430`, `#431`)
- **URL Allowlist & Redirect Defense:** Post-redirect landing URLs are re-validated against `allowed_domains`, and `validate_http_url_host` splits authority on `['/', '?', '#', '\\']` with strict host/port validation to block `?`/`#`/`\` allowlist bypasses.
- **Local Ollama FastActor Readiness:** Added `OllamaFastActorConfig::build_provider`, `--ollama-model <tag>` wiring in `examples/live_dual_brain_ollama_demo.rs`, `BrowserBridgeTarget::init_snapshot()`, Markdown-fenced JSON extraction for small local models, `<untrusted_ui_summary>` prompt isolation, and `OMEGA_CDP_HEADLESS=0` for live desktop debugging.
- **Durable Alaya & Subprocess Safety:** TTL-aware macro lookup/distillation and persistent revocations across restarts in Rust & Python; 4 MiB read cap + unique `0o600` atomic writes in `FileAlayaMacroStore`; concurrent stderr draining & bounded stdout in `UbuntuAtSpiSubprocessBackend` and `AllowlistedCliTarget`; whitespace-only HITL approval token rejection; target error feedback into `DualBrainRouter`.

### Track A — MCP Safety Proxy Hardening (`#433`)
- **Path Traversal & Nested JSON Defense:** Preserves leading `..` on relative paths, recursively inspects nested JSON path arguments (depth-capped), and rejects NUL bytes fail-closed.
- **Tamper-Evident Policy Store:** `PolicyStore::load_version` verifies stored SHA-256 digests and validates policies fail-closed on load, with unique `fsync` + `0o600` atomic writes.
- **OIDC & Transport Bounds:** Enforces `https://` on remote OIDC `userinfo_url` (1 MiB cap), enforces JWT `nbf` and non-empty `hs256_secret`, and caps upstream MCP Stdio/HTTP responses at 16 MiB.

### Governance (`#432`)
- Added `POSITIONING.md`, `docs/BACKLOG_IDEAS.md`, and updated `AGENTS.md` and `.github/pull_request_template.md`.
