# Omega Cognitive Kernel v5.0.4

Released on 2026-12-22.

## Security & Reliability Hardening (`#518`)
- **CSP Sandbox Isolation on `/files/*`**: All artifact downloads and previews now emit `Content-Security-Policy: default-src 'none'; sandbox` and `X-Content-Type-Options: nosniff`, with `Content-Disposition` filename sanitization.
- **CSRF Protection on `POST /api/*`**: State-changing kill-switch and HITL approval endpoints now require `X-Omega-Console: 1` and reject `Sec-Fetch-Site: cross-site` requests with `403 Forbidden`.
- **HITL Pending Ticket Deduplication**: Retried high-risk `sandbox_gui_action` calls reuse existing active `Pending` approval tickets instead of creating duplicates.
- **Bounded HTTP Parsing, Concurrency & Streaming**: Request headers are bounded (`8192` bytes/line, max `64` headers -> `431`), concurrent connections are capped at `32` (`503`), and `/files/*` streams directly via `io::copy` without buffering full files in RAM.
- **Akashic Audit Hash-Chain Integrity & Symlink Filtering**: `last_audit_hash` advances only when `writeln!` succeeds, and `list_artifacts` excludes symlinks resolving outside the artifact directory.

## CI & Documentation Maintenance (`#505`, `#508`, `#512`, `#516`, `#517`)
- Fixed docs-only PR ruleset deadlock for `Python bindings (3.10..3.15)` required checks (`#517`).
- Merged Chinese core concepts documentation (`#516`), weekly runtime report `2026-W52` (`#505`), refreshed Rust lockfiles (`#512`), and updated `peter-evans/create-pull-request` to `8.1.4` (`#508`).
