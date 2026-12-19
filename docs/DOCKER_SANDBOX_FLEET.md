# Hard-Isolated Docker Sandbox Fleet (`omega-sandbox-fleet` & `omega-sandbox-mcp`)

Decouples the **Omega Cognitive Kernel host brain** (Rust `omega-kernel`, Control Panel, approvals, and API credentials) from the **execution target** (ephemeral non-root Docker containers running Xvfb + headless Chromium + optional `ffmpeg` session recording + optional CAD/PCB desktop engineering tools).

## Core Security Invariants

1. **Hard Isolation**: Every sandbox runs with `--rm`, `--cap-drop=ALL`, `--security-opt=no-new-privileges:true`, `--read-only`, `--pids-limit 256`, bounded CPU/RAM, writable `mode=1777` `tmpfs` mounts, and loopback-only CDP port publishing (`127.0.0.1:<port>:9222`).
2. **Zero-Credential Separation**: API keys (`OPENAI_API_KEY`, `NVIDIA_API_KEY`, `KIMI_API_KEY`, `DEEPSEEK_API_KEY`, `OPENROUTER_API_KEY`, `ANTHROPIC_API_KEY`, `GEMINI_API_KEY`, `GH_TOKEN`) live strictly on the host. `audit_no_secret_leak()` fails closed before `docker run` if any secret-like environment variable or sensitive host mount (`~/.ssh`, `~/.aws`, `docker.sock`, etc.) is ever passed.
3. **Concurrent Workshop Scheduling (1–8 Workers)**: Spin up up to 8 isolated sandboxes simultaneously (ideal for Oracle Cloud ARM64 4 vCPU / 24 GB RAM hosts), with optional `ffmpeg` X11 video recording (`--record-video`) for verifiable replay.
4. **Hardcore Desktop Engineering + Model-Neutral MCP Bridge**: Layer OpenSCAD, SolveSpace, KiCad (`kicad-cli`), `xdotool`, and `scrot` on top of the base sandbox image (`--profile desktop-eng`), and expose all 6 tools over standard **MCP JSON-RPC 2.0 stdio** (`scripts/omega-sandbox-mcp.py`) for any model provider (`openai`, `deepseek`, `kimi`, `nvidia`, `openrouter`, `anthropic`, `gemini`, `ollama`, or offline `mock`).

## Quickstart: Base Browser Fleet (Ubuntu / Oracle Cloud ARM64)

```bash
# 1) Build the multi-arch base sandbox image (amd64 & arm64 supported)
python3 scripts/omega-sandbox-fleet.py build

# 2) Launch 4 isolated sandboxes on loopback-only CDP ports (with video recording optional)
python3 scripts/omega-sandbox-fleet.py up --workers 4 --memory 1536m --cpus 1.0 --record-video

# 3) Inspect active fleet & loopback CDP endpoints
python3 scripts/omega-sandbox-fleet.py status

# 4) Tear down and destroy all sandbox containers cleanly
python3 scripts/omega-sandbox-fleet.py down
```

## Quickstart: Desktop Engineering Profile (3D CAD + KiCad PCB + MCP)

```bash
# 1) Layer OpenSCAD, SolveSpace, KiCad, xdotool, scrot on top of omega-sandbox:v4.4.0
python3 scripts/omega-sandbox-fleet.py build --profile desktop-eng

# 2) Launch 2 isolated desktop-engineering sandboxes with video replay
python3 scripts/omega-sandbox-fleet.py up --profile desktop-eng --workers 2 --memory 2048m --cpus 1.5 --record-video
sleep 3

# 3) Run real verifiable 3D CAD (STL + PNG) and KiCad PCB (SVG + DRC) tasks inside the sandbox
python3 scripts/omega-sandbox-mcp.py --run-preset cad_bracket_3d --provider mock
python3 scripts/omega-sandbox-mcp.py --run-preset pcb_led_board --provider mock

# 4) Start the model-neutral MCP stdio server for any MCP-compatible client
python3 scripts/omega-sandbox-mcp.py --serve-stdio
```

## Offline / CI Dry-Run Verification

```bash
python3 scripts/omega-sandbox-fleet.py run --workers 4 --dry-run
python3 scripts/omega-sandbox-mcp.py --list-tools
python3 scripts/omega-sandbox-mcp.py --run-preset cad_bracket_3d --provider deepseek --dry-run
```
