# Release Notes — `v4.5.0` (2026-12-19)

Hard-isolated multi-worker Docker sandbox fleet, zero-credential host routing, model-neutral desktop engineering MCP bridge (OpenSCAD / SolveSpace / KiCad), and zero-dependency Tailscale mobile web preview — all verified live on ARM64 hardware (`Oracle Cloud 4 vCPU / 24 GB RAM`).

## Highlights

### Hard-Isolated Multi-Worker Docker Sandbox Fleet (`#489`, `#490`, `#491`)
- **Hard isolation (`deploy/sandbox/Dockerfile`, `deploy/sandbox/worker-entrypoint.sh`, `scripts/omega-sandbox-fleet.py`):** Launches 1–8 concurrent ephemeral Chromium/X11 worker containers with `--rm`, `--cap-drop=ALL`, `--security-opt=no-new-privileges:true`, `--read-only`, `--pids-limit 256`, `mode=1777` `tmpfs` (`/tmp` and `/dev/shm`), non-root `omega` user (`WORKDIR /tmp`), loopback-only CDP ports, and optional `ffmpeg` X11 session video recording.
- **Zero-credential separation:** `audit_no_secret_leak()` blocks API keys, tokens, and host filesystem mounts from ever entering sandbox containers; credentials stay strictly on the host router.
- **ARM64 live verification:** Verified 4 concurrent hardened workers stably online on Oracle Cloud ARM64.

### Desktop Engineering Profile & Model-Neutral MCP Bridge (`#492`, `#493`, `#494`)
- **Desktop engineering sandbox (`deploy/sandbox/Dockerfile.desktop-eng`, `--profile desktop-eng`):** Layers OpenSCAD, SolveSpace, KiCad, `xdotool`, and `scrot` on top of the hardened base sandbox image.
- **Model-neutral JSON-RPC 2.0 MCP stdio bridge (`scripts/omega-sandbox-mcp.py`, `scripts/test-sandbox-mcp.py`):** Exposes 6 MCP tools across 9 model-neutral providers (OpenAI, Anthropic, Gemini, DeepSeek, Kimi, Qwen, OpenRouter, Ollama, mock) with allowlisted container execution, fail-closed X11 GUI approval gates, and 3 engineering presets (`cad_bracket_3d`, `pcb_led_board`, `geo_streetview_probe`).
- **Read-only `tmpfs` streaming & KiCad 6/7+ compatibility:** Streams container artifacts directly via `docker exec` stdin/stdout instead of `docker cp` (which bypasses runtime `tmpfs` under `--read-only`) and supports both Debian Bookworm KiCad 6 (`pcbnew`, `(version 20211014)`) and KiCad 7+/8+ (`kicad-cli`). Verified live on ARM64: OpenSCAD 3D bracket rendered in `0.581s`; KiCad `6.0.11+dfsg-1` exported 1,244-byte SVG and 149-byte DRC JSON (`violations: 0`).

### Zero-Dependency Tailscale Mobile Artifact Preview (`#495`)
- **Tailscale-first web gallery (`scripts/omega-sandbox-preview.py`, `scripts/test-sandbox-preview.py`):** Pure Python stdlib HTTP server for `reports/sandbox-artifacts` that auto-binds to the local Tailscale IPv4 (`100.x.y.z`) or `127.0.0.1` fallback (never public `0.0.0.0` by default), with strict path-traversal and extension allowlists, mobile-first filtering, light grid mat for KiCad SVGs, DRC summaries, HTML5 video playback, and tap-to-zoom lightbox.

### Reproducible Benchmark, Demo GIF & CI Tooling (`#483`, `#484`, `#486`, `#487`, `#488`)
- Added reproducible `v4.4.0` benchmark runner, report (`reports/v4.4.0-benchmark.md`), and 18.6s demo GIF (`docs/assets/omega-v440-demo.gif`), hardened `--mode live` HTTP timeout/retry and `409 Conflict` attach handling, synced web demo pages, and enabled ruleset-safe fast-skip CI for docs-only PRs.

## Verification
- `cargo metadata --locked --format-version 1` and `cargo metadata --manifest-path bindings/python/Cargo.toml --locked --format-version 1` passed.
- `python3 scripts/check-release-version.py v4.5.0` and `python3 scripts/test-python-release-workflow.py` passed.
- `python3 -m unittest scripts/test-sandbox-fleet.py scripts/test-sandbox-mcp.py scripts/test-sandbox-preview.py` (15/15) passed.
- End-to-end ARM64 live verification on Oracle Cloud (`4 vCPU / 24 GB RAM`) confirmed 4-worker fleet, OpenSCAD 3D rendering, KiCad PCB/DRC export, and Tailscale iPhone web preview.
