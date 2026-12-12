# Omega Gatekeeper on Cloudflare (Pages + Workers + Tunnel)

Put Cloudflare in front of Omega Gatekeeper across three zero-friction layers:

## 1. Cloudflare Pages — Interactive Browser Sandbox (`site/`)

Host `site/` on Cloudflare Pages so any visitor can test bounded parameter clamping (`4 -> 500`), MCP path-traversal blocking (`../etc/passwd`), adaptive rate-limit tightening, and 1-call rollback with zero local installation.

- **Build command:** *(none — static `site/`)* or `./scripts/build-wasm-playground.sh`
- **Build output directory:** `site`

## 2. Cloudflare Workers — Cloud MCP Gatekeeper (`deploy/cloudflare-worker/`)

Deploy a zero-dependency Streamable HTTP Gatekeeper in front of any remote MCP server:

```bash
cd deploy/cloudflare-worker
node test_worker.mjs
npx wrangler deploy
```

Configure `UPSTREAM_MCP_URL`, `DENY_TOOLS`, `ALLOWED_PATH_PREFIXES`, and `MAX_CALLS_PER_MINUTE` in `deploy/cloudflare-worker/wrangler.toml`.

## 3. Cloudflare Tunnel + Access — Protect Self-Hosted `mcp-view` (`deploy/cloudflare-tunnel/`)

Run `omega-kernel mcp-view` on Oracle Cloud or any Linux VPS bound strictly to `127.0.0.1:8787` (no public firewall ports opened), then route it through `cloudflared` + Cloudflare Access:

```bash
cloudflared tunnel login
cloudflared tunnel create omega-gatekeeper
cp deploy/cloudflare-tunnel/config.yml.example ~/.cloudflared/config.yml
# Fill <TUNNEL_ID> and <YOUR_DOMAIN>, then protect gatekeeper.<YOUR_DOMAIN> with Cloudflare Zero Trust Access.
./deploy/cloudflare-tunnel/start-gatekeeper.sh /tmp/omega-audits
```

## 4. Relationship to Vercel (`examples/observability/`)

- **Primary public sandbox:** Cloudflare Pages (`site/` -> `https://omega-cognitive-kernel.pages.dev/`).
- **Optional observability demo preview:** Vercel (`omega-cognitive-kernel-observability`) serves the static causal simulation in `examples/observability/index.html`. Full Prometheus/Grafana metrics collection requires running `docker compose up` locally in `examples/observability/`.
- If you only want a single hosted web demo, you can disconnect the Vercel GitHub App integration in Vercel Project Settings (`Settings -> Git`) without affecting `site/` on Cloudflare Pages.
