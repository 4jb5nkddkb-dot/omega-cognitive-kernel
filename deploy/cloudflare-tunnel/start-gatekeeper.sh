#!/usr/bin/env bash
set -euo pipefail

# Launch read-only Omega Gatekeeper Control Plane bound strictly to loopback (127.0.0.1:8787),
# then expose it privately via Cloudflare Tunnel + Cloudflare Access.
AUDIT_DIR="${1:-/tmp/omega-audits}"
mkdir -p "$AUDIT_DIR"

omega-kernel mcp-view \
  --audit-dir "$AUDIT_DIR" \
  --listen 127.0.0.1:8787 &
VIEW_PID=$!

trap 'kill "$VIEW_PID" 2>/dev/null || true' EXIT

exec cloudflared tunnel run "${CLOUDFLARE_TUNNEL_NAME:-omega-gatekeeper}"
