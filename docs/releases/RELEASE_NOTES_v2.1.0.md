# Omega Cognitive Kernel / Omega Gatekeeper v2.1.0 Release Notes

**`v2.1.0`** converges the `omega-cognitive-kernel` runtime into **Omega Gatekeeper**: a unified AI safety gatekeeper across MCP, HTTP, and Python channels, backed by bounded adaptive rate-limit valves, encrypted state/audit vaults, a unified `mcp-view` control plane, and ready-to-deploy Cloudflare edge integrations.

## What Shipped in v2.1.0

1. **Bounded Adaptive Rate-Limit Valve (`mcp-proxy`, `#352`):**
   - Connected the kernel's bounded adaptive control loop (`AdaptiveValvePolicy`, `--adaptive-valve` / `adaptive_valve` policy section) to `omega-kernel mcp-proxy`.
   - When upstream servers return consecutive errors, timeouts, or `429` responses, `effective_max_calls_per_minute` tightens within configured `[min, max]` bounds and `max_step_delta` (`valve_tightened` in `active` mode; `shadow_valve_would_tighten` in `shadow` mode). Clean responses recover capacity (`valve_recovered`), and `reset_adaptive_valve()` restores baseline limits in one step.
2. **One-Flag Encrypted State & Audit Vault (`mcp-serve`, `mcp-proxy`, `#352`):**
   - Added `--encrypt-state` and `--state-key` (`OMEGA_STATE_KEY` env var) backed by `omega_cognitive_kernel::safety::Vault` (`XChaCha20-Poly1305`) to seal `<audit-log>.vault` in `mcp-proxy` and `gatekeeper_state.vault` in `mcp-serve`.
3. **Unified Control Plane (`mcp-view`) & 3-Line Python Gatekeeper (`#353`):**
   - Upgraded `omega-kernel mcp-view` (`Omega Gatekeeper — Unified Control Plane`) to surface `valve_adjustments` / `valve_events` separately from `upstream_error_calls` and inspect optional `--state-dir` (`guard_scopes` from `mcp-serve`) alongside `mcp-proxy` audit telemetry.
   - Added `examples/python/gatekeeper_3lines.py` and `docs/PYTHON_GATEKEEPER.md` demonstrating how to wrap any Python function or API call behind Omega Gatekeeper in 3 lines of code, and aligned `README.md` and `bindings/python/PYTHON_README.md`.
4. **Cloudflare Pages Sandbox, Workers Gatekeeper & Tunnel Hosting (`#354`):**
   - **Cloudflare Pages Interactive Sandbox (`site/`):** Zero-install browser sandbox (`site/index.html`, `site/app.js`, `scripts/build-wasm-playground.sh`) demonstrating `4 -> 500` parameter blocking, bounded clamping, one-click rollback, and upstream `429` adaptive valve tightening.
   - **Cloudflare Workers MCP Gatekeeper (`deploy/cloudflare-worker/`):** Zero-dependency remote Streamable HTTP MCP gatekeeper Worker (`src/index.js`, `wrangler.toml`, `test_worker.mjs`) enforcing tool allow/deny globs, lexical `..` path-traversal protection, per-tool/per-scope rate limits, `Authorization` passthrough, and audit response headers.
   - **Cloudflare Tunnel + Access Hosting (`deploy/cloudflare-tunnel/`, `docs/CLOUDFLARE.md`):** Ready-to-use `cloudflared` configuration and startup script for exposing self-hosted `mcp-view` and `mcp-proxy` behind Cloudflare Access with zero open public ports.

## Known Limitations

- **Cloudflare Worker State Scope:** The zero-dependency Worker example enforces in-isolate sliding-window rate limits per edge PoP; global cross-PoP coordination requires Durable Objects or upstream `omega-kernel mcp-proxy`.
- **Legacy Split HTTP+SSE (2024-11-05 `GET /sse` + `POST /messages`):** `mcp-proxy` supports `stdio` and Streamable HTTP; legacy two-endpoint background SSE servers are not supported.
- **Control Plane Scope:** `mcp-view` remains intentionally read-only (`POST`/`PUT`/`DELETE` return `405 Method Not Allowed`).
