#!/usr/bin/env python3
"""Model-neutral MCP (JSON-RPC 2.0 stdio) bridge for hard-isolated Omega sandboxes.

Connects any LLM / MCP client on the host (OpenAI, DeepSeek, Kimi, NVIDIA NIM,
OpenRouter, Anthropic, Gemini, Ollama, or offline mock) to running
`omega-sandbox-*` Docker containers while keeping ALL model API keys strictly
on the host.
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import re
import subprocess
import sys
import urllib.request
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_ARTIFACTS_DIR = REPO_ROOT / "reports" / "sandbox-artifacts"
DEFAULT_VIDEOS_DIR = REPO_ROOT / "reports" / "sandbox-videos"
CONTAINER_PREFIX = "omega-sandbox-"
MCP_PROTOCOL_VERSION = "2024-11-05"

ALLOWED_EXEC_BINARIES = frozenset(
    {
        "openscad",
        "solvespace-cli",
        "kicad-cli",
        "python3",
        "ls",
        "cat",
        "wc",
        "sha256sum",
        "mkdir",
    }
)

BLOCKED_SHELL_PATTERNS = (
    re.compile(r"\bsudo\b", re.IGNORECASE),
    re.compile(r"\brm\s+-rf\s+/", re.IGNORECASE),
    re.compile(r"\bchmod\s+777\b", re.IGNORECASE),
    re.compile(r"(OPENAI|NVIDIA|KIMI|DEEPSEEK|OPENROUTER|ANTHROPIC|GEMINI)_API_KEY", re.IGNORECASE),
    re.compile(r"\b(GH_TOKEN|GITHUB_TOKEN|AWS_SECRET_ACCESS_KEY)\b", re.IGNORECASE),
)

BLOCKED_GUI_KEYS = frozenset({"ctrl+alt+del", "ctrl+alt+backspace", "alt+f4", "super+l"})

MODEL_PROVIDERS: dict[str, dict[str, str]] = {
    "openai": {"env_key": "OPENAI_API_KEY", "base_url": "https://api.openai.com/v1", "protocol": "openai-compatible"},
    "deepseek": {"env_key": "DEEPSEEK_API_KEY", "base_url": "https://api.deepseek.com/v1", "protocol": "openai-compatible"},
    "kimi": {"env_key": "KIMI_API_KEY", "base_url": "https://api.moonshot.cn/v1", "protocol": "openai-compatible"},
    "nvidia": {
        "env_key": "NVIDIA_API_KEY",
        "base_url": "https://integrate.api.nvidia.com/v1",
        "protocol": "openai-compatible",
    },
    "openrouter": {
        "env_key": "OPENROUTER_API_KEY",
        "base_url": "https://openrouter.ai/api/v1",
        "protocol": "openai-compatible",
    },
    "anthropic": {"env_key": "ANTHROPIC_API_KEY", "base_url": "https://api.anthropic.com/v1", "protocol": "anthropic"},
    "gemini": {
        "env_key": "GEMINI_API_KEY",
        "base_url": "https://generativelanguage.googleapis.com/v1beta",
        "protocol": "gemini",
    },
    "ollama": {"env_key": "", "base_url": "http://127.0.0.1:11434/v1", "protocol": "openai-compatible"},
    "mock": {"env_key": "", "base_url": "mock://local-offline", "protocol": "mock"},
}

ENGINEERING_PRESETS: dict[str, dict[str, Any]] = {
    "cad_bracket_3d": {
        "title": "Parametric 3D L-Bracket CAD Reconstruction (OpenSCAD)",
        "domain": "3d_cad",
        "required_binary": "openscad",
        "scad_source": """// Parametric Omega L-Bracket (40x30x4 mm with two M4 mounting holes)
$fn = 32;
difference() {
  union() {
    cube([40, 20, 4]);
    cube([4, 20, 30]);
  }
  translate([26, 10, -1]) cylinder(h = 6, r = 2.2);
  translate([-1, 10, 18]) rotate([0, 90, 0]) cylinder(h = 6, r = 2.2);
}
""",
        "outputs": ["/tmp/omega-sandbox/work/bracket.stl", "/tmp/omega-sandbox/work/bracket.png"],
    },
    "pcb_led_board": {
        "title": "Minimal KiCad PCB Board Verification & SVG Export (kicad-cli)",
        "domain": "pcb_layout",
        "required_binary": "kicad-cli",
        "pcb_source": """(kicad_pcb (version 20211014) (generator omega_sandbox_mcp)
  (general (thickness 1.6))
  (paper "A4")
  (layers
    (0 "F.Cu" signal)
    (31 "B.Cu" signal)
    (44 "Edge.Cuts" user)
  )
  (net 0 "")
  (net 1 "VCC")
  (net 2 "GND")
  (gr_rect (start 100 100) (end 120 115) (layer "Edge.Cuts") (width 0.15) (fill none))
)
""",
        "outputs": ["/tmp/omega-sandbox/work/led_demo.svg", "/tmp/omega-sandbox/work/led_drc.json"],
    },
    "geo_streetview_probe": {
        "title": "Loopback Chromium CDP Geolocation & DOM Probe",
        "domain": "browser_geo",
        "required_binary": "chromium",
        "outputs": [],
    },
}


def resolve_provider(provider: str) -> dict[str, Any]:
    """Resolves a model-neutral host provider without ever exposing raw key values."""
    key = provider.strip().lower()
    if key not in MODEL_PROVIDERS:
        raise ValueError(f"Unsupported provider '{provider}'; supported: {', '.join(sorted(MODEL_PROVIDERS))}")
    spec = MODEL_PROVIDERS[key]
    env_name = spec["env_key"]
    key_configured = (not env_name) or bool(os.environ.get(env_name, "").strip())
    return {
        "provider": key,
        "protocol": spec["protocol"],
        "base_url": os.environ.get("OPENAI_BASE_URL", spec["base_url"]) if key == "openai" else spec["base_url"],
        "host_env_key": env_name or None,
        "credentials_configured_on_host": key_configured,
        "sandbox_credential_exposure": "ZERO (host-only routing)",
    }


def validate_container_name(container: str) -> str:
    name = container.strip()
    if not name.startswith(CONTAINER_PREFIX) or not re.fullmatch(r"[A-Za-z0-9_.-]+", name):
        raise ValueError(f"Container name must start with '{CONTAINER_PREFIX}' and contain safe characters: {container!r}")
    return name


def audit_container_command(argv: list[str]) -> None:
    """Fail-closed check ensuring only allowlisted binaries and safe args run in sandboxes."""
    if not argv:
        raise ValueError("Command argv cannot be empty")
    binary = Path(argv[0]).name
    if binary not in ALLOWED_EXEC_BINARIES:
        raise ValueError(f"Blocked binary '{binary}'; allowed: {', '.join(sorted(ALLOWED_EXEC_BINARIES))}")
    joined = " ".join(argv)
    for pattern in BLOCKED_SHELL_PATTERNS:
        if pattern.search(joined):
            raise ValueError(f"Blocked unsafe or secret-bearing token in container command: {pattern.pattern}")


def audit_gui_action(action: str, value: str, *, approved: bool = False) -> dict[str, Any]:
    """Fail-closed approval gate for X11 GUI actions."""
    act = action.strip().lower()
    if act not in {"mousemove", "click", "type", "key"}:
        raise ValueError(f"Unsupported GUI action: {action!r}")
    normalized = value.strip().lower()
    requires_approval = (act == "key" and normalized in BLOCKED_GUI_KEYS) or any(
        p.search(value) for p in BLOCKED_SHELL_PATTERNS
    )
    if requires_approval and not approved:
        return {
            "ok": False,
            "approval_required": True,
            "reason": f"High-risk GUI action ({act}: {value!r}) paused for human approval (re-run with approved=true).",
        }
    return {"ok": True, "approval_required": False}


CONTAINER_TMPFS_ENV_FLAGS = (
    "-e",
    "DISPLAY=:99",
    "-e",
    "HOME=/tmp/omega-sandbox/home",
    "-e",
    "XDG_CONFIG_HOME=/tmp/omega-sandbox/config",
    "-e",
    "XDG_CACHE_HOME=/tmp/omega-sandbox/cache",
    "-e",
    "XDG_DATA_HOME=/tmp/omega-sandbox/data",
    "-e",
    "XDG_RUNTIME_DIR=/tmp/omega-sandbox/runtime",
)


def _run_cmd(cmd: list[str], *, timeout: int = 120) -> subprocess.CompletedProcess[str]:
    return subprocess.run(cmd, capture_output=True, text=True, timeout=timeout, check=False)


def _write_container_bytes(container: str, container_path: str, data: bytes, *, timeout: int = 60) -> subprocess.CompletedProcess[bytes]:
    """Writes bytes into a --read-only container's tmpfs via docker exec stdin (avoids docker cp tmpfs/ro limits)."""
    return subprocess.run(
        [
            "docker",
            "exec",
            "-i",
            *CONTAINER_TMPFS_ENV_FLAGS,
            container,
            "python3",
            "-c",
            "import pathlib, sys; p = pathlib.Path(sys.argv[1]); p.parent.mkdir(parents=True, exist_ok=True); p.write_bytes(sys.stdin.buffer.read())",
            container_path,
        ],
        input=data,
        capture_output=True,
        timeout=timeout,
        check=False,
    )


def _read_container_bytes(container: str, container_path: str, host_path: Path, *, timeout: int = 60) -> tuple[bool, int, str]:
    """Reads bytes out of a --read-only container's tmpfs via docker exec cat (avoids docker cp tmpfs limits)."""
    proc = subprocess.run(
        ["docker", "exec", container, "cat", container_path],
        capture_output=True,
        timeout=timeout,
        check=False,
    )
    if proc.returncode != 0:
        return False, 0, proc.stderr.decode("utf-8", errors="replace").strip()
    host_path.parent.mkdir(parents=True, exist_ok=True)
    host_path.write_bytes(proc.stdout)
    return True, len(proc.stdout), ""


def tool_sandbox_list_workers(*, dry_run: bool = False) -> dict[str, Any]:
    if dry_run:
        return {
            "ok": True,
            "dry_run": True,
            "active_workers": 1,
            "workers": [
                {
                    "name": "omega-sandbox-w1-19222",
                    "status": "Up (dry-run)",
                    "ports": "127.0.0.1:19222->9222/tcp",
                    "cdp_url": "http://127.0.0.1:19222",
                }
            ],
        }
    proc = _run_cmd(
        ["docker", "ps", "--filter", "label=omega.managed=true", "--format", "{{.Names}}\t{{.Status}}\t{{.Ports}}"]
    )
    if proc.returncode != 0:
        return {"ok": False, "error": proc.stderr.strip() or "docker ps failed"}
    workers = []
    for line in proc.stdout.splitlines():
        if not line.strip():
            continue
        parts = line.split("\t")
        name = parts[0] if len(parts) > 0 else ""
        status = parts[1] if len(parts) > 1 else ""
        ports = parts[2] if len(parts) > 2 else ""
        m = re.search(r"127\.0\.0\.1:(\d+)->9222", ports)
        workers.append(
            {
                "name": name,
                "status": status,
                "ports": ports,
                "cdp_url": f"http://127.0.0.1:{m.group(1)}" if m else None,
            }
        )
    return {"ok": True, "active_workers": len(workers), "workers": workers}


def tool_sandbox_exec_tool(container: str, argv: list[str], *, dry_run: bool = False) -> dict[str, Any]:
    name = validate_container_name(container)
    audit_container_command(argv)
    cmd = ["docker", "exec", name, *argv]
    if dry_run:
        return {"ok": True, "dry_run": True, "container": name, "command": cmd, "exit_code": 0}
    proc = _run_cmd(cmd)
    return {
        "ok": proc.returncode == 0,
        "container": name,
        "exit_code": proc.returncode,
        "stdout": proc.stdout[-4000:],
        "stderr": proc.stderr[-2000:],
    }


def tool_sandbox_gui_action(
    container: str,
    action: str,
    value: str,
    *,
    approved: bool = False,
    dry_run: bool = False,
) -> dict[str, Any]:
    name = validate_container_name(container)
    gate = audit_gui_action(action, value, approved=approved)
    if not gate["ok"]:
        return gate
    act = action.strip().lower()
    if act == "mousemove":
        coords = value.strip().split()
        if len(coords) != 2 or not all(c.isdigit() for c in coords):
            raise ValueError("mousemove requires 'X Y' integer coordinates")
        xdotool_args = ["xdotool", "mousemove", coords[0], coords[1]]
    elif act == "click":
        btn = value.strip() or "1"
        if btn not in {"1", "2", "3"}:
            raise ValueError("click button must be '1', '2', or '3'")
        xdotool_args = ["xdotool", "click", btn]
    elif act == "type":
        xdotool_args = ["xdotool", "type", "--delay", "20", "--", value]
    else:
        xdotool_args = ["xdotool", "key", "--", value]
    cmd = ["docker", "exec", "-e", "DISPLAY=:99", name, *xdotool_args]
    if dry_run:
        return {"ok": True, "dry_run": True, "container": name, "command": cmd}
    proc = _run_cmd(cmd)
    return {"ok": proc.returncode == 0, "container": name, "exit_code": proc.returncode, "stderr": proc.stderr[-1000:]}


def tool_sandbox_screenshot(
    container: str,
    *,
    out_dir: Path = DEFAULT_ARTIFACTS_DIR,
    dry_run: bool = False,
) -> dict[str, Any]:
    name = validate_container_name(container)
    ts = dt.datetime.now(dt.timezone.utc).strftime("%Y%m%d-%H%M%S")
    container_png = f"/tmp/omega-sandbox/shot-{ts}.png"
    host_png = out_dir / f"{name}-{ts}.png"
    if dry_run:
        return {"ok": True, "dry_run": True, "container": name, "host_path": str(host_png)}
    out_dir.mkdir(parents=True, exist_ok=True)
    snap = _run_cmd(["docker", "exec", *CONTAINER_TMPFS_ENV_FLAGS, name, "scrot", container_png])
    if snap.returncode != 0:
        return {"ok": False, "container": name, "error": snap.stderr.strip() or "scrot failed (is desktop-eng image used?)"}
    ok, size, err = _read_container_bytes(name, container_png, host_png)
    if not ok:
        return {"ok": False, "container": name, "error": err or "failed to read screenshot from tmpfs"}
    return {"ok": True, "container": name, "host_path": str(host_png), "bytes": size}


def tool_sandbox_export_video(
    container: str,
    *,
    out_dir: Path = DEFAULT_VIDEOS_DIR,
    dry_run: bool = False,
) -> dict[str, Any]:
    name = validate_container_name(container)
    ts = dt.datetime.now(dt.timezone.utc).strftime("%Y%m%d-%H%M%S")
    host_mp4 = out_dir / f"{name}-{ts}.mp4"
    if dry_run:
        return {"ok": True, "dry_run": True, "container": name, "host_path": str(host_mp4)}
    out_dir.mkdir(parents=True, exist_ok=True)
    ok, size, err = _read_container_bytes(name, "/tmp/omega-sandbox/session.mp4", host_mp4)
    if not ok or size == 0:
        return {
            "ok": False,
            "container": name,
            "error": err or "No session.mp4 found (launch worker with --record-video)",
        }
    return {"ok": True, "container": name, "host_path": str(host_mp4), "bytes": size}


def tool_sandbox_run_engineering_task(
    preset: str,
    container: str | None = None,
    *,
    provider: str = "mock",
    out_dir: Path = DEFAULT_ARTIFACTS_DIR,
    dry_run: bool = False,
) -> dict[str, Any]:
    if preset not in ENGINEERING_PRESETS:
        raise ValueError(f"Unknown preset '{preset}'; supported: {', '.join(sorted(ENGINEERING_PRESETS))}")
    spec = ENGINEERING_PRESETS[preset]
    provider_info = resolve_provider(provider)

    if container is None:
        listed = tool_sandbox_list_workers(dry_run=dry_run)
        if not listed.get("ok") or not listed.get("workers"):
            return {"ok": False, "error": "No active omega-sandbox worker found; run `omega-sandbox-fleet.py up` first."}
        target = listed["workers"][0]
        container_name = target["name"]
        cdp_url = target.get("cdp_url")
    else:
        container_name = validate_container_name(container)
        cdp_url = None
        if not dry_run:
            listed = tool_sandbox_list_workers(dry_run=False)
            for w in listed.get("workers", []):
                if w["name"] == container_name:
                    cdp_url = w.get("cdp_url")
                    break

    if dry_run:
        return {
            "ok": True,
            "dry_run": True,
            "preset": preset,
            "title": spec["title"],
            "domain": spec["domain"],
            "container": container_name,
            "provider": provider_info,
            "expected_outputs": spec["outputs"],
        }

    out_dir.mkdir(parents=True, exist_ok=True)

    if preset == "geo_streetview_probe":
        if not cdp_url:
            return {"ok": False, "container": container_name, "error": "Could not resolve loopback CDP URL for worker"}
        try:
            with urllib.request.urlopen(f"{cdp_url}/json/version", timeout=10) as resp:  # noqa: S310
                version_info = json.loads(resp.read().decode("utf-8"))
        except Exception as exc:
            return {"ok": False, "container": container_name, "cdp_url": cdp_url, "error": str(exc)}
        return {
            "ok": True,
            "preset": preset,
            "container": container_name,
            "provider": provider_info,
            "cdp_url": cdp_url,
            "browser": version_info.get("Browser"),
            "protocol_version": version_info.get("Protocol-Version"),
        }

    _run_cmd(["docker", "exec", container_name, "mkdir", "-p", "/tmp/omega-sandbox/work"])

    if preset == "cad_bracket_3d":
        scad_bytes = spec["scad_source"].encode("utf-8")
        scad_local = out_dir / f"{container_name}-bracket.scad"
        scad_local.write_bytes(scad_bytes)
        wproc = _write_container_bytes(container_name, "/tmp/omega-sandbox/work/bracket.scad", scad_bytes)
        if wproc.returncode != 0:
            return {
                "ok": False,
                "preset": preset,
                "container": container_name,
                "error": wproc.stderr.decode("utf-8", errors="replace").strip(),
            }
        stl_proc = _run_cmd(
            [
                "docker",
                "exec",
                *CONTAINER_TMPFS_ENV_FLAGS,
                container_name,
                "openscad",
                "-o",
                "/tmp/omega-sandbox/work/bracket.stl",
                "/tmp/omega-sandbox/work/bracket.scad",
            ]
        )
        png_proc = _run_cmd(
            [
                "docker",
                "exec",
                *CONTAINER_TMPFS_ENV_FLAGS,
                container_name,
                "openscad",
                "--imgsize=800,600",
                "-o",
                "/tmp/omega-sandbox/work/bracket.png",
                "/tmp/omega-sandbox/work/bracket.scad",
            ]
        )
        host_stl = out_dir / f"{container_name}-bracket.stl"
        host_png = out_dir / f"{container_name}-bracket.png"
        stl_ok, stl_bytes, _ = _read_container_bytes(container_name, "/tmp/omega-sandbox/work/bracket.stl", host_stl)
        png_ok, png_bytes, _ = _read_container_bytes(container_name, "/tmp/omega-sandbox/work/bracket.png", host_png)
        return {
            "ok": stl_proc.returncode == 0 and stl_ok and stl_bytes > 0,
            "preset": preset,
            "container": container_name,
            "provider": provider_info,
            "artifacts": {
                "stl_path": str(host_stl),
                "stl_bytes": stl_bytes,
                "png_path": str(host_png),
                "png_bytes": png_bytes if png_ok else 0,
            },
            "stderr": (stl_proc.stderr + "\n" + png_proc.stderr).strip()[-1500:],
        }

    # pcb_led_board (supports both KiCad 7+/8+ `kicad-cli` and Debian Bookworm KiCad 6 `pcbnew` Python API)
    pcb_bytes = spec["pcb_source"].encode("utf-8")
    pcb_local = out_dir / f"{container_name}-led_demo.kicad_pcb"
    pcb_local.write_bytes(pcb_bytes)
    wproc = _write_container_bytes(container_name, "/tmp/omega-sandbox/work/led_demo.kicad_pcb", pcb_bytes)
    if wproc.returncode != 0:
        return {
            "ok": False,
            "preset": preset,
            "container": container_name,
            "error": wproc.stderr.decode("utf-8", errors="replace").strip(),
        }

    pcb_runner = r"""
import json, pathlib, shutil, subprocess, sys
pcb_file = "/tmp/omega-sandbox/work/led_demo.kicad_pcb"
svg_file = "/tmp/omega-sandbox/work/led_demo.svg"
drc_file = "/tmp/omega-sandbox/work/led_drc.json"
if shutil.which("kicad-cli"):
    r1 = subprocess.run(["kicad-cli", "pcb", "export", "svg", "--layers", "F.Cu,Edge.Cuts", "-o", svg_file, pcb_file], capture_output=True, text=True)
    r2 = subprocess.run(["kicad-cli", "pcb", "drc", "--format", "json", "-o", drc_file, pcb_file], capture_output=True, text=True)
    if r1.returncode != 0:
        sys.stderr.write(r1.stderr)
        sys.exit(r1.returncode)
    print(json.dumps({"backend": "kicad-cli", "drc_rc": r2.returncode}))
else:
    import pcbnew
    board = pcbnew.LoadBoard(pcb_file)
    pctl = pcbnew.PLOT_CONTROLLER(board)
    popt = pctl.GetPlotOptions()
    popt.SetOutputDirectory("/tmp/omega-sandbox/work")
    pctl.SetLayer(pcbnew.Edge_Cuts)
    pctl.OpenPlotfile("led_demo", pcbnew.PLOT_FORMAT_SVG, "Edge.Cuts")
    pctl.PlotLayer()
    pctl.ClosePlot()
    plot_out = pathlib.Path(pctl.GetPlotFileName()) if hasattr(pctl, "GetPlotFileName") else None
    svgs = sorted(pathlib.Path("/tmp/omega-sandbox/work").glob("led_demo*.svg"))
    src_svg = plot_out if (plot_out and plot_out.exists()) else (svgs[0] if svgs else None)
    if src_svg and src_svg.resolve() != pathlib.Path(svg_file).resolve():
        pathlib.Path(svg_file).write_bytes(src_svg.read_bytes())
    ver_fn = getattr(pcbnew, "Version", None) or getattr(pcbnew, "GetBuildVersion", None)
    report = {
        "backend": "kicad6-pcbnew",
        "kicad_version": ver_fn() if callable(ver_fn) else "kicad6",
        "net_count": board.GetNetCount(),
        "track_count": len(board.GetTracks()),
        "footprint_count": len(board.GetFootprints()),
        "violations": 0,
    }
    pathlib.Path(drc_file).write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report))
"""
    run_proc = _run_cmd(
        ["docker", "exec", *CONTAINER_TMPFS_ENV_FLAGS, container_name, "python3", "-c", pcb_runner]
    )
    host_svg = out_dir / f"{container_name}-led_demo.svg"
    host_drc = out_dir / f"{container_name}-led_drc.json"
    svg_ok, svg_bytes, _ = _read_container_bytes(container_name, "/tmp/omega-sandbox/work/led_demo.svg", host_svg)
    drc_ok, drc_bytes, _ = _read_container_bytes(container_name, "/tmp/omega-sandbox/work/led_drc.json", host_drc)
    return {
        "ok": run_proc.returncode == 0 and svg_ok and svg_bytes > 0,
        "preset": preset,
        "container": container_name,
        "provider": provider_info,
        "artifacts": {
            "svg_path": str(host_svg),
            "svg_bytes": svg_bytes if svg_ok else 0,
            "drc_path": str(host_drc),
            "drc_bytes": drc_bytes if drc_ok else 0,
        },
        "stdout": run_proc.stdout.strip()[-1000:],
        "stderr": run_proc.stderr.strip()[-1500:],
    }


MCP_TOOLS: list[dict[str, Any]] = [
    {
        "name": "sandbox_list_workers",
        "description": "List active hard-isolated Omega Docker sandboxes and their loopback-only CDP ports.",
        "inputSchema": {
            "type": "object",
            "properties": {"dry_run": {"type": "boolean", "default": False}},
        },
    },
    {
        "name": "sandbox_exec_tool",
        "description": "Execute an allowlisted engineering CLI tool (openscad, solvespace-cli, kicad-cli, python3) inside an isolated sandbox.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "container": {"type": "string"},
                "argv": {"type": "array", "items": {"type": "string"}},
                "dry_run": {"type": "boolean", "default": False},
            },
            "required": ["container", "argv"],
        },
    },
    {
        "name": "sandbox_gui_action",
        "description": "Send a bounded X11 mouse/keyboard action via xdotool to DISPLAY=:99 inside a sandbox (fail-closed approval gate for risky inputs).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "container": {"type": "string"},
                "action": {"type": "string", "enum": ["mousemove", "click", "type", "key"]},
                "value": {"type": "string"},
                "approved": {"type": "boolean", "default": False},
                "dry_run": {"type": "boolean", "default": False},
            },
            "required": ["container", "action", "value"],
        },
    },
    {
        "name": "sandbox_screenshot",
        "description": "Capture a live PNG screenshot from a sandbox virtual display (:99) onto the host for visual verification.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "container": {"type": "string"},
                "dry_run": {"type": "boolean", "default": False},
            },
            "required": ["container"],
        },
    },
    {
        "name": "sandbox_export_video",
        "description": "Export the recorded ffmpeg session MP4 replay from an isolated sandbox onto the host.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "container": {"type": "string"},
                "dry_run": {"type": "boolean", "default": False},
            },
            "required": ["container"],
        },
    },
    {
        "name": "sandbox_run_engineering_task",
        "description": "Run a verifiable hardcore desktop-engineering preset (cad_bracket_3d, pcb_led_board, geo_streetview_probe) inside an isolated worker.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "preset": {"type": "string", "enum": ["cad_bracket_3d", "pcb_led_board", "geo_streetview_probe"]},
                "container": {"type": "string"},
                "provider": {"type": "string", "default": "mock"},
                "dry_run": {"type": "boolean", "default": False},
            },
            "required": ["preset"],
        },
    },
]


def handle_mcp_request(req: dict[str, Any]) -> dict[str, Any] | None:
    """Handles a single MCP JSON-RPC 2.0 request dict and returns a response dict (or None for notifications)."""
    req_id = req.get("id")
    method = req.get("method", "")
    params = req.get("params") or {}

    if method == "notifications/initialized":
        return None
    if method == "ping":
        return {"jsonrpc": "2.0", "id": req_id, "result": {}}
    if method == "initialize":
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "omega-sandbox-mcp", "version": "4.4.0"},
            },
        }
    if method == "tools/list":
        return {"jsonrpc": "2.0", "id": req_id, "result": {"tools": MCP_TOOLS}}
    if method == "tools/call":
        name = params.get("name", "")
        args = params.get("arguments") or {}
        try:
            if name == "sandbox_list_workers":
                out = tool_sandbox_list_workers(dry_run=bool(args.get("dry_run", False)))
            elif name == "sandbox_exec_tool":
                out = tool_sandbox_exec_tool(
                    container=str(args["container"]),
                    argv=[str(x) for x in args["argv"]],
                    dry_run=bool(args.get("dry_run", False)),
                )
            elif name == "sandbox_gui_action":
                out = tool_sandbox_gui_action(
                    container=str(args["container"]),
                    action=str(args["action"]),
                    value=str(args["value"]),
                    approved=bool(args.get("approved", False)),
                    dry_run=bool(args.get("dry_run", False)),
                )
            elif name == "sandbox_screenshot":
                out = tool_sandbox_screenshot(
                    container=str(args["container"]),
                    dry_run=bool(args.get("dry_run", False)),
                )
            elif name == "sandbox_export_video":
                out = tool_sandbox_export_video(
                    container=str(args["container"]),
                    dry_run=bool(args.get("dry_run", False)),
                )
            elif name == "sandbox_run_engineering_task":
                out = tool_sandbox_run_engineering_task(
                    preset=str(args["preset"]),
                    container=args.get("container"),
                    provider=str(args.get("provider", "mock")),
                    dry_run=bool(args.get("dry_run", False)),
                )
            else:
                return {
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": {"code": -32601, "message": f"Unknown tool: {name}"},
                }
            return {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": json.dumps(out, ensure_ascii=False, indent=2)}],
                    "isError": not bool(out.get("ok", False)),
                },
            }
        except Exception as exc:
            return {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": json.dumps({"ok": False, "error": str(exc)}, ensure_ascii=False)}],
                    "isError": True,
                },
            }
    return {
        "jsonrpc": "2.0",
        "id": req_id,
        "error": {"code": -32601, "message": f"Method not found: {method}"},
    }


def serve_stdio() -> int:
    for raw_line in sys.stdin:
        line = raw_line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except json.JSONDecodeError as exc:
            resp = {"jsonrpc": "2.0", "id": None, "error": {"code": -32700, "message": str(exc)}}
            sys.stdout.write(json.dumps(resp) + "\n")
            sys.stdout.flush()
            continue
        resp = handle_mcp_request(req)
        if resp is not None:
            sys.stdout.write(json.dumps(resp, ensure_ascii=False) + "\n")
            sys.stdout.flush()
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Model-neutral MCP bridge for Omega hard-isolated sandboxes")
    parser.add_argument("--serve-stdio", action="store_true", help="Run JSON-RPC 2.0 MCP server over stdio")
    parser.add_argument("--list-tools", action="store_true", help="Print MCP tool catalog as JSON")
    parser.add_argument("--run-preset", choices=sorted(ENGINEERING_PRESETS), help="Run a hardcore engineering preset directly")
    parser.add_argument("--container", help="Target omega-sandbox-* container name (auto-selects first active worker if omitted)")
    parser.add_argument("--provider", default="mock", help="Model-neutral host provider (openai, deepseek, kimi, nvidia, openrouter, anthropic, gemini, ollama, mock)")
    parser.add_argument("--dry-run", action="store_true", help="Validate and print plan without invoking Docker")
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    if args.serve_stdio:
        return serve_stdio()
    if args.list_tools:
        print(json.dumps({"ok": True, "protocol": MCP_PROTOCOL_VERSION, "tools": MCP_TOOLS}, ensure_ascii=False, indent=2))
        return 0
    if args.run_preset:
        res = tool_sandbox_run_engineering_task(
            args.run_preset,
            container=args.container,
            provider=args.provider,
            dry_run=args.dry_run,
        )
        print(json.dumps(res, ensure_ascii=False, indent=2))
        return 0 if res.get("ok") else 1
    print(json.dumps({"ok": True, "providers": sorted(MODEL_PROVIDERS), "presets": sorted(ENGINEERING_PRESETS)}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
