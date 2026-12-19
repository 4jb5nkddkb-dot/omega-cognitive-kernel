#!/usr/bin/env python3
"""Host-side Hard-Isolated Multi-Sandbox Fleet Orchestrator (stdlib only).

Implements three core isolation & scheduling invariants for Omega Cognitive Kernel:
  1) Hard Isolation: Host runs the Rust brain & approvals; ephemeral non-root Docker
     containers (`--rm`, `--cap-drop=ALL`, `--security-opt=no-new-privileges:true`,
     `--read-only`, `--pids-limit`) run target Chromium/Xvfb sessions.
  2) Zero-Credential Separation: Host API keys/tokens NEVER enter sandbox containers.
     `audit_no_secret_leak()` fails closed before any container launch if a secret env
     var or sensitive host path appears in docker arguments.
  3) Concurrent Workshop Scheduler: Launches 1..8 isolated sandboxes on loopback-only
     ports (`127.0.0.1:<port>`), dispatches tasks concurrently via ThreadPoolExecutor,
     and guarantees teardown on exit.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import datetime as dt
import json
import re
import socket
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
SANDBOX_DOCKER_DIR = REPO_ROOT / "deploy" / "sandbox"
DEFAULT_IMAGE = "omega-sandbox:v4.4.0"
DESKTOP_ENG_IMAGE = "omega-sandbox-eng:v4.4.0"
PROFILE_IMAGES = {
    "browser": (DEFAULT_IMAGE, "Dockerfile"),
    "desktop-eng": (DESKTOP_ENG_IMAGE, "Dockerfile.desktop-eng"),
}
DEFAULT_FLEET_MANIFEST = REPO_ROOT / ".omega-panel" / "fleet.json"
CONTAINER_PREFIX = "omega-sandbox-w"
MAX_WORKERS = 8
MIN_WORKERS = 1

FORBIDDEN_ENV_PATTERNS = (
    re.compile(r"API_KEY", re.IGNORECASE),
    re.compile(r"SECRET", re.IGNORECASE),
    re.compile(r"TOKEN", re.IGNORECASE),
    re.compile(r"PASSWORD", re.IGNORECASE),
    re.compile(r"CREDENTIAL", re.IGNORECASE),
    re.compile(r"PRIVATE_KEY", re.IGNORECASE),
)

FORBIDDEN_MOUNT_SUBSTRINGS = (
    "/.ssh",
    "/.aws",
    "/.gnupg",
    "/.kube",
    "/.config/gh",
    "/var/run/docker.sock",
)


def validate_worker_count(workers: int) -> int:
    if not isinstance(workers, int) or workers < MIN_WORKERS or workers > MAX_WORKERS:
        raise ValueError(f"workers must be between {MIN_WORKERS} and {MAX_WORKERS} (got {workers})")
    return workers


def allocate_loopback_ports(count: int, *, start_port: int = 0) -> list[int]:
    """Allocates `count` distinct free loopback TCP ports on 127.0.0.1."""
    validate_worker_count(count)
    if start_port > 0:
        return [start_port + i for i in range(count)]
    sockets: list[socket.socket] = []
    ports: list[int] = []
    try:
        for _ in range(count):
            s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            s.bind(("127.0.0.1", 0))
            ports.append(int(s.getsockname()[1]))
            sockets.append(s)
    finally:
        for s in sockets:
            s.close()
    return ports


def audit_no_secret_leak(cmd: list[str]) -> None:
    """Fail-closed invariant: rejects any docker command containing secret env vars or sensitive mounts."""
    for idx, token in enumerate(cmd):
        if token in ("-e", "--env") and idx + 1 < len(cmd):
            env_spec = cmd[idx + 1]
            key = env_spec.split("=", 1)[0]
            for pat in FORBIDDEN_ENV_PATTERNS:
                if pat.search(key):
                    raise ValueError(f"Refusing to pass secret-like env var into sandbox: {key}")
        if token.startswith("--env="):
            key = token.split("=", 1)[1].split("=", 1)[0]
            for pat in FORBIDDEN_ENV_PATTERNS:
                if pat.search(key):
                    raise ValueError(f"Refusing to pass secret-like env var into sandbox: {key}")
        if token in ("-v", "--volume", "--mount") and idx + 1 < len(cmd):
            mount_spec = cmd[idx + 1]
            for bad in FORBIDDEN_MOUNT_SUBSTRINGS:
                if bad in mount_spec:
                    raise ValueError(f"Refusing to mount sensitive host path into sandbox: {mount_spec}")


def build_docker_run_cmd(
    *,
    worker_id: int,
    host_cdp_port: int,
    image: str = DEFAULT_IMAGE,
    memory: str = "1536m",
    cpus: str = "1.0",
    pids_limit: int = 256,
    record_video: bool = False,
    network: str = "bridge",
) -> list[str]:
    """Builds a hardened, zero-credential `docker run` invocation for one sandbox worker."""
    name = f"{CONTAINER_PREFIX}{worker_id}-{host_cdp_port}"
    cmd = [
        "docker",
        "run",
        "-d",
        "--rm",
        "--name",
        name,
        "--label",
        "omega.managed=true",
        "--label",
        f"omega.worker_id={worker_id}",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges:true",
        "--read-only",
        "--tmpfs",
        "/tmp:rw,noexec,nosuid,size=512m,mode=1777",
        "--tmpfs",
        "/dev/shm:rw,noexec,nosuid,size=512m,mode=1777",
        "--memory",
        memory,
        "--cpus",
        str(cpus),
        "--pids-limit",
        str(pids_limit),
        "--network",
        network,
        "-p",
        f"127.0.0.1:{host_cdp_port}:9222",
        "-e",
        "OMEGA_SANDBOX_CDP_PORT=9222",
        "-e",
        f"OMEGA_RECORD_VIDEO={'1' if record_video else '0'}",
        image,
    ]
    audit_no_secret_leak(cmd)
    return cmd


def _run_cmd(cmd: list[str], *, timeout: int = 120) -> subprocess.CompletedProcess[str]:
    return subprocess.run(cmd, capture_output=True, text=True, timeout=timeout, check=False)


def resolve_profile_image(profile: str, explicit_image: str | None) -> tuple[str, Path]:
    if profile not in PROFILE_IMAGES:
        raise ValueError(f"Unsupported profile: {profile!r}")
    default_tag, dockerfile_name = PROFILE_IMAGES[profile]
    return (explicit_image or default_tag), (SANDBOX_DOCKER_DIR / dockerfile_name)


def cmd_build(args: argparse.Namespace) -> int:
    image, dockerfile = resolve_profile_image(args.profile, args.image)
    cmd = ["docker", "build", "-f", str(dockerfile), "-t", image, str(SANDBOX_DOCKER_DIR)]
    if args.dry_run:
        print(json.dumps({"ok": True, "dry_run": True, "profile": args.profile, "image": image, "command": cmd}, indent=2))
        return 0
    proc = subprocess.run(cmd, cwd=str(REPO_ROOT), check=False)
    return int(proc.returncode)


def cmd_up(args: argparse.Namespace) -> int:
    workers = validate_worker_count(args.workers)
    resolved_image, _ = resolve_profile_image(args.profile, args.image)
    ports = allocate_loopback_ports(workers, start_port=args.start_port)
    launched: list[dict[str, Any]] = []

    for idx, port in enumerate(ports, start=1):
        docker_cmd = build_docker_run_cmd(
            worker_id=idx,
            host_cdp_port=port,
            image=resolved_image,
            memory=args.memory,
            cpus=args.cpus,
            record_video=args.record_video,
            network=args.network,
        )
        name = docker_cmd[docker_cmd.index("--name") + 1]
        entry: dict[str, Any] = {
            "worker_id": idx,
            "container_name": name,
            "cdp_url": f"http://127.0.0.1:{port}",
            "host_cdp_port": port,
            "record_video": bool(args.record_video),
            "command": docker_cmd,
        }
        if args.dry_run:
            entry["status"] = "dry_run"
        else:
            proc = _run_cmd(docker_cmd)
            if proc.returncode != 0:
                print(f"ERROR launching worker {idx}: {proc.stderr.strip()}", file=sys.stderr)
                return 1
            entry["container_id"] = proc.stdout.strip()
            entry["status"] = "running"
        launched.append(entry)

    manifest = {
        "ts": dt.datetime.now(dt.timezone.utc).isoformat(),
        "image": resolved_image,
        "workers": launched,
    }
    if not args.dry_run:
        manifest_path = Path(args.manifest)
        manifest_path.parent.mkdir(parents=True, exist_ok=True)
        manifest_path.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

    print(json.dumps({"ok": True, "dry_run": bool(args.dry_run), "fleet": manifest}, ensure_ascii=False, indent=2))
    return 0


def cmd_status(args: argparse.Namespace) -> int:
    manifest_path = Path(args.manifest)
    if args.dry_run:
        print(json.dumps({"ok": True, "dry_run": True, "manifest_exists": manifest_path.exists()}, indent=2))
        return 0
    proc = _run_cmd(
        ["docker", "ps", "--filter", "label=omega.managed=true", "--format", "{{.Names}}\t{{.Status}}\t{{.Ports}}"]
    )
    if proc.returncode != 0:
        print(proc.stderr.strip(), file=sys.stderr)
        return int(proc.returncode)
    rows = []
    for line in proc.stdout.splitlines():
        if not line.strip():
            continue
        parts = line.split("\t")
        rows.append(
            {
                "name": parts[0] if len(parts) > 0 else "",
                "status": parts[1] if len(parts) > 1 else "",
                "ports": parts[2] if len(parts) > 2 else "",
            }
        )
    print(json.dumps({"ok": True, "active_workers": len(rows), "workers": rows}, ensure_ascii=False, indent=2))
    return 0


def cmd_down(args: argparse.Namespace) -> int:
    if args.dry_run:
        print(json.dumps({"ok": True, "dry_run": True, "action": "stop_all_omega_managed"}, indent=2))
        return 0
    ps = _run_cmd(["docker", "ps", "-q", "--filter", "label=omega.managed=true"])
    ids = [line.strip() for line in ps.stdout.splitlines() if line.strip()]
    removed = 0
    if ids:
        _run_cmd(["docker", "rm", "-f", *ids])
        removed = len(ids)
    manifest_path = Path(args.manifest)
    if manifest_path.exists():
        manifest_path.unlink()
    print(json.dumps({"ok": True, "removed_containers": removed}, indent=2))
    return 0


def run_batch_tasks(
    tasks: list[dict[str, Any]],
    *,
    workers: int,
    image: str = DEFAULT_IMAGE,
    memory: str = "1536m",
    cpus: str = "1.0",
    record_video: bool = False,
    dry_run: bool = False,
) -> dict[str, Any]:
    """Dispatches tasks concurrently across `1..workers` isolated sandboxes with guaranteed cleanup."""
    validate_worker_count(workers)
    effective_workers = min(workers, max(1, len(tasks)))
    ports = allocate_loopback_ports(effective_workers)

    def _exec_one(slot: int, task: dict[str, Any]) -> dict[str, Any]:
        port = ports[slot % effective_workers]
        docker_cmd = build_docker_run_cmd(
            worker_id=slot + 1,
            host_cdp_port=port,
            image=image,
            memory=memory,
            cpus=cpus,
            record_video=record_video,
        )
        tid = str(task.get("id") or f"task_{slot + 1}")
        started = time.monotonic()
        if dry_run:
            return {
                "task_id": tid,
                "worker_slot": slot + 1,
                "cdp_url": f"http://127.0.0.1:{port}",
                "status": "dry_run_ok",
                "elapsed_ms": round((time.monotonic() - started) * 1000.0, 2),
                "zero_credential_verified": True,
            }

        cname = docker_cmd[docker_cmd.index("--name") + 1]
        up_proc = _run_cmd(docker_cmd)
        if up_proc.returncode != 0:
            return {
                "task_id": tid,
                "worker_slot": slot + 1,
                "status": "launch_failed",
                "error": up_proc.stderr.strip(),
            }
        try:
            time.sleep(1.0)
            return {
                "task_id": tid,
                "worker_slot": slot + 1,
                "container_name": cname,
                "cdp_url": f"http://127.0.0.1:{port}",
                "status": "sandbox_ready",
                "elapsed_ms": round((time.monotonic() - started) * 1000.0, 2),
                "zero_credential_verified": True,
            }
        finally:
            _run_cmd(["docker", "rm", "-f", cname])

    results: list[dict[str, Any]] = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=effective_workers) as pool:
        futures = [pool.submit(_exec_one, idx, task) for idx, task in enumerate(tasks)]
        for fut in concurrent.futures.as_completed(futures):
            results.append(fut.result())

    results.sort(key=lambda r: r["worker_slot"])
    return {
        "ok": True,
        "dry_run": dry_run,
        "workers": effective_workers,
        "total_tasks": len(tasks),
        "results": results,
    }


def cmd_run(args: argparse.Namespace) -> int:
    if args.tasks_json:
        tasks = json.loads(Path(args.tasks_json).read_text(encoding="utf-8"))
    else:
        tasks = [
            {"id": f"sandbox_slot_{i}", "goal": f"isolated verification slot {i}"}
            for i in range(1, args.workers + 1)
        ]
    report = run_batch_tasks(
        tasks,
        workers=args.workers,
        image=resolve_profile_image(args.profile, args.image)[0],
        memory=args.memory,
        cpus=args.cpus,
        record_video=args.record_video,
        dry_run=args.dry_run,
    )
    print(json.dumps(report, ensure_ascii=False, indent=2))
    return 0


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Omega Hard-Isolated Multi-Sandbox Fleet Orchestrator")
    sub = parser.add_subparsers(dest="subcommand", required=True)

    p_build = sub.add_parser("build", help="Build the hardened omega-sandbox Docker image")
    p_build.add_argument("--profile", choices=sorted(PROFILE_IMAGES), default="browser")
    p_build.add_argument("--image", default=None)
    p_build.add_argument("--dry-run", action="store_true")
    p_build.set_defaults(func=cmd_build)

    p_up = sub.add_parser("up", help="Launch 1..8 isolated sandbox containers on loopback ports")
    p_up.add_argument("--profile", choices=sorted(PROFILE_IMAGES), default="browser")
    p_up.add_argument("--workers", type=int, default=4)
    p_up.add_argument("--start-port", type=int, default=0, help="Optional fixed base port (0 = ephemeral)")
    p_up.add_argument("--image", default=None)
    p_up.add_argument("--memory", default="1536m")
    p_up.add_argument("--cpus", default="1.0")
    p_up.add_argument("--network", default="bridge")
    p_up.add_argument("--record-video", action="store_true")
    p_up.add_argument("--manifest", default=str(DEFAULT_FLEET_MANIFEST))
    p_up.add_argument("--dry-run", action="store_true")
    p_up.set_defaults(func=cmd_up)

    p_status = sub.add_parser("status", help="Show active Omega-managed sandbox workers")
    p_status.add_argument("--manifest", default=str(DEFAULT_FLEET_MANIFEST))
    p_status.add_argument("--dry-run", action="store_true")
    p_status.set_defaults(func=cmd_status)

    p_run = sub.add_parser("run", help="Dispatch tasks concurrently across isolated sandboxes with auto-teardown")
    p_run.add_argument("--profile", choices=sorted(PROFILE_IMAGES), default="browser")
    p_run.add_argument("--tasks-json", default="")
    p_run.add_argument("--workers", type=int, default=4)
    p_run.add_argument("--image", default=None)
    p_run.add_argument("--memory", default="1536m")
    p_run.add_argument("--cpus", default="1.0")
    p_run.add_argument("--record-video", action="store_true")
    p_run.add_argument("--dry-run", action="store_true")
    p_run.set_defaults(func=cmd_run)

    p_down = sub.add_parser("down", help="Force-remove all Omega-managed sandbox containers")
    p_down.add_argument("--manifest", default=str(DEFAULT_FLEET_MANIFEST))
    p_down.add_argument("--dry-run", action="store_true")
    p_down.set_defaults(func=cmd_down)

    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_arg_parser().parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    sys.exit(main())
