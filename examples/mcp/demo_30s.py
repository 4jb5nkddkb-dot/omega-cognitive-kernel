#!/usr/bin/env python3
"""30-second before/after demo of Omega MCP Guard (`omega-kernel mcp-serve`).

Runs the real `omega-kernel` binary over JSON-RPC 2.0 stdio with zero external
Python dependencies. Shows:
  1. BEFORE (no guard): an agent jumps `max_concurrency` from 4 -> 500 directly.
  2. AFTER — Shadow mode (default): Omega MCP Guard blocks the unsafe jump and
     keeps `max_concurrency` safely at 4.0 while logging the violation.
  3. AFTER — Active mode + clamp: Omega MCP Guard clamps 500 -> 6.0 (max step +2),
     then rolls back cleanly to 4.0 in a single call.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


def resolve_binary() -> list[str]:
    if env_bin := os.environ.get("OMEGA_KERNEL_BIN"):
        return [env_bin]
    if found := shutil.which("omega-kernel"):
        return [found]
    return ["cargo", "run", "--quiet", "--bin", "omega-kernel", "--"]


def rpc_session(cmd: list[str], requests: list[dict]) -> list[dict]:
    stdin_payload = "\n".join(json.dumps(r) for r in requests) + "\n"
    proc = subprocess.run(
        cmd,
        input=stdin_payload,
        text=True,
        capture_output=True,
        check=True,
    )
    return [json.loads(line) for line in proc.stdout.splitlines() if line.strip()]


def main() -> int:
    binary = resolve_binary()
    print("=== Omega MCP Guard: 30-Second Before / After Demo ===\n")

    # 1. BEFORE (unprotected)
    print("[1/3] BEFORE (no guard)")
    print("  Baseline: max_concurrency = 4.0")
    print("  Agent proposes: max_concurrency = 500.0")
    print("  Result: APPLIED UNCHECKED -> max_concurrency = 500.0 (rate-limit storm!)\n")

    with tempfile.TemporaryDirectory(prefix="omega-mcp-demo-") as tmp:
        shadow_state = str(Path(tmp) / "shadow-state.json")
        active_state = str(Path(tmp) / "active-state.json")

        # 2. AFTER — Shadow mode (safe default)
        print("[2/3] AFTER — Shadow Mode (default: --template api-gateway --mode shadow)")
        shadow_cmd = [
            *binary,
            "--state",
            shadow_state,
            "mcp-serve",
            "--template",
            "api-gateway",
            "--mode",
            "shadow",
        ]
        shadow_resps = rpc_session(
            shadow_cmd,
            [
                {
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {
                        "name": "omega_guard_propose",
                        "arguments": {"candidate_params": {"max_concurrency": 500.0}},
                    },
                },
                {
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {"name": "omega_guard_status", "arguments": {}},
                },
            ],
        )
        blocked_msg = (
            shadow_resps[0].get("error", {}).get("message")
            or shadow_resps[0]["result"]["content"][0]["text"]
        )
        status_json = json.loads(shadow_resps[1]["result"]["content"][0]["text"])
        print("  Agent proposes: max_concurrency = 500.0")
        print(f"  Blocked: {blocked_msg}")
        print(
            f"  Confirmed max_concurrency stays at: {status_json['confirmed_policy']['params']['max_concurrency']}\n"
        )

        # 3. AFTER — Active mode with clamp + 1-call rollback
        print("[3/3] AFTER — Active Mode + Safe Clamp + 1-Call Rollback")
        active_cmd = [
            *binary,
            "--state",
            active_state,
            "mcp-serve",
            "--template",
            "api-gateway",
            "--mode",
            "active",
        ]
        active_resps = rpc_session(
            active_cmd,
            [
                {
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {
                        "name": "omega_guard_propose",
                        "arguments": {
                            "candidate_params": {"max_concurrency": 500.0},
                            "clamp": True,
                        },
                    },
                },
                {
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {
                        "name": "omega_guard_recommend_recovery",
                        "arguments": {"recovery_params": {"max_concurrency": 4.0}},
                    },
                },
            ],
        )
        clamped = json.loads(active_resps[0]["result"]["content"][0]["text"])
        recovery = json.loads(active_resps[1]["result"]["content"][0]["text"])
        print("  Agent proposes: max_concurrency = 500.0 (with clamp=true)")
        print(
            f"  Clamped & Applied: max_concurrency = {clamped['confirmed_policy']['params']['max_concurrency']} "
            "(respects max_step_delta = +2.0)"
        )
        print(
            f"  1-Call Rollback target: max_concurrency = {recovery['recovery_params']['max_concurrency']} "
            f"(version {recovery['next_candidate_version']})"
        )

    print("\nDone. Safe by default, bounded when active, always reversible.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
