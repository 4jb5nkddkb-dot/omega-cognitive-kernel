# Hard-Isolated Docker Sandbox Fleet (`omega-sandbox-fleet`)

Decouples the **Omega Cognitive Kernel host brain** (Rust `omega-kernel`, Control Panel, approvals, and API credentials) from the **execution target** (ephemeral non-root Docker containers running Xvfb + headless Chromium + optional `ffmpeg` session recording).

## Core Security Invariants

1. **Hard Isolation**: Every sandbox runs with `--rm`, `--cap-drop=ALL`, `--security-opt=no-new-privileges:true`, `--read-only`, `--pids-limit 256`, bounded CPU/RAM, and loopback-only CDP port publishing (`127.0.0.1:<port>:9222`). If a task wrecks the browser/container, the host remains untouched and the container is destroyed on teardown.
2. **Zero-Credential Separation**: API keys (`OPENAI_API_KEY`, `NVIDIA_API_KEY`, `KIMI_API_KEY`, `DEEPSEEK_API_KEY`, `OPENROUTER_API_KEY`, `GH_TOKEN`) live strictly on the host. `audit_no_secret_leak()` fails closed before `docker run` if any secret-like environment variable or sensitive host mount (`~/.ssh`, `~/.aws`, `docker.sock`, etc.) is ever passed.
3. **Concurrent Workshop Scheduling (1–8 Workers)**: Spin up up to 8 isolated sandboxes simultaneously (ideal for Oracle Cloud ARM64 4 vCPU / 24 GB RAM hosts), with optional `ffmpeg` X11 video recording (`--record-video`) for verifiable replay.

## Quickstart (Ubuntu / Oracle Cloud ARM64)

```bash
# 1) Build the multi-arch sandbox image (amd64 & arm64 supported)
python3 scripts/omega-sandbox-fleet.py build

# 2) Launch 4 isolated sandboxes on loopback-only CDP ports (with video recording optional)
python3 scripts/omega-sandbox-fleet.py up --workers 4 --memory 1536m --cpus 1.0 --record-video

# 3) Inspect active fleet & loopback CDP endpoints
python3 scripts/omega-sandbox-fleet.py status

# 4) Tear down and destroy all sandbox containers cleanly
python3 scripts/omega-sandbox-fleet.py down
```

## Offline / CI Dry-Run Verification

```bash
python3 scripts/omega-sandbox-fleet.py run --workers 4 --dry-run
```
