"""Zero-dependency Model Context Protocol (MCP) stdio server for Omega AdaptiveGuard.

Exposes Omega Cognitive Kernel's bounded adaptation guardrail as standard MCP tools
over JSON-RPC 2.0 stdio, compatible with Claude Desktop, Cursor, Gemini CLI, and
any MCP-compliant host.

Tools exposed:
  - omega_guard_status            Inspect current mode, params, and counters
  - omega_guard_propose           Propose (and in active mode apply) bounded params
  - omega_guard_record_outcome    Settle completed or unknown execution feedback
  - omega_guard_recommend_recovery Produce monotonic versioned rollback advice

Usage:
    python3 examples/python/mcp_guardrail_server.py --mode shadow --state ./guard.json
    python3 examples/python/mcp_guardrail_server.py --mode active --state ./guard.json
"""

from __future__ import annotations

import argparse
import json
import sys
import threading
from typing import Any, TextIO

import omega_cognitive_kernel_python as ok

SERVER_INFO = {
    "name": "omega-cognitive-kernel-guardrail",
    "version": "1.3.0",
}

PROTOCOL_VERSION = "2024-11-05"

TOOLS: list[dict[str, Any]] = [
    {
        "name": "omega_guard_status",
        "description": "Return current AdaptiveGuard mode, active parameters, and proposal/settlement stats.",
        "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
    },
    {
        "name": "omega_guard_propose",
        "description": "Propose bounded policy parameter changes; applies and acknowledges automatically in active mode.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "candidate_params": {
                    "type": "object",
                    "additionalProperties": {"type": "number"},
                    "description": "Map of parameter names to finite float values.",
                },
                "request_digest": {
                    "type": "string",
                    "description": "Optional caller-supplied digest describing the trigger context.",
                },
            },
            "required": ["candidate_params"],
            "additionalProperties": False,
        },
    },
    {
        "name": "omega_guard_record_outcome",
        "description": "Record completed or unknown execution outcome for a previously applied proposal_id.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "proposal_id": {"type": "string"},
                "reward": {"type": "number"},
                "error_delta": {"type": "number", "default": 0.0},
                "risk_delta": {"type": "number", "default": 0.0},
                "unknown": {"type": "boolean", "default": False},
            },
            "required": ["proposal_id"],
            "additionalProperties": False,
        },
    },
    {
        "name": "omega_guard_recommend_recovery",
        "description": "Return a monotonic versioned rollback recommendation targeting baseline or custom params.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "recovery_params": {
                    "type": "object",
                    "additionalProperties": {"type": "number"},
                }
            },
            "additionalProperties": False,
        },
    },
]


class OmegaMcpServer:
    """Thread-safe JSON-RPC 2.0 MCP handler backed by `AdaptiveGuard`."""

    def __init__(
        self,
        baseline: dict[str, float],
        mode: str = "shadow",
        state_path: str | None = None,
    ) -> None:
        self._lock = threading.RLock()
        mode_lower = mode.lower()
        if mode_lower == "active":
            self._guard = ok.AdaptiveGuard.active(baseline, state_path=state_path)
        elif mode_lower == "keep":
            self._guard = ok.AdaptiveGuard.keep(baseline, state_path=state_path)
        else:
            self._guard = ok.AdaptiveGuard.shadow(baseline, state_path=state_path)

    def handle_request(self, req: dict[str, Any]) -> dict[str, Any] | None:
        req_id = req.get("id")
        method = req.get("method", "")
        params = req.get("params") or {}

        # Notifications have no id and expect no response.
        if req_id is None and method.startswith("notifications/"):
            return None

        try:
            if method == "initialize":
                result: Any = {
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {"tools": {}},
                    "serverInfo": SERVER_INFO,
                }
            elif method == "ping":
                result = {}
            elif method == "tools/list":
                result = {"tools": TOOLS}
            elif method == "tools/call":
                result = self._call_tool(
                    params.get("name", ""),
                    params.get("arguments") or {},
                )
            else:
                return {
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": {"code": -32601, "message": f"Method not found: {method}"},
                }
            return {"jsonrpc": "2.0", "id": req_id, "result": result}
        except Exception as exc:  # noqa: BLE001
            return {
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {"code": -32602, "message": str(exc)},
            }

    def _call_tool(self, name: str, args: dict[str, Any]) -> dict[str, Any]:
        with self._lock:
            if name == "omega_guard_status":
                payload = self._guard.stats()
            elif name == "omega_guard_propose":
                candidate = {str(k): float(v) for k, v in args["candidate_params"].items()}
                payload = self._guard.propose_and_apply(
                    candidate,
                    request_digest=args.get("request_digest"),
                )
            elif name == "omega_guard_record_outcome":
                pid = str(args["proposal_id"])
                if args.get("unknown", False):
                    payload = self._guard.record_unknown(pid)
                else:
                    payload = self._guard.record_outcome(
                        pid,
                        reward=float(args["reward"]),
                        error_delta=float(args.get("error_delta", 0.0)),
                        risk_delta=float(args.get("risk_delta", 0.0)),
                    )
            elif name == "omega_guard_recommend_recovery":
                raw = args.get("recovery_params")
                target = (
                    {str(k): float(v) for k, v in raw.items()} if raw is not None else None
                )
                payload = self._guard.recommend_recovery(target)
            else:
                raise ValueError(f"Unknown tool: {name}")

        return {
            "content": [{"type": "text", "text": json.dumps(payload)}],
            "isError": False,
        }

    def serve_stdio(self, inp: TextIO = sys.stdin, out: TextIO = sys.stdout) -> None:
        for line in inp:
            stripped = line.strip()
            if not stripped:
                continue
            try:
                req = json.loads(stripped)
            except json.JSONDecodeError as exc:
                resp: dict[str, Any] | None = {
                    "jsonrpc": "2.0",
                    "id": None,
                    "error": {"code": -32700, "message": f"Parse error: {exc}"},
                }
            else:
                resp = self.handle_request(req)
            if resp is not None:
                out.write(json.dumps(resp) + "\n")
                out.flush()


def main() -> None:
    parser = argparse.ArgumentParser(description="Omega AdaptiveGuard MCP stdio server")
    parser.add_argument("--mode", choices=["keep", "shadow", "active"], default="shadow")
    parser.add_argument("--state", default=None, help="Optional JSON state file path")
    parser.add_argument(
        "--baseline-json",
        default='{"max_concurrency": 4.0, "retry_backoff_ms": 40.0}',
        help="Baseline policy parameters JSON object",
    )
    args = parser.parse_args()
    baseline = {str(k): float(v) for k, v in json.loads(args.baseline_json).items()}
    server = OmegaMcpServer(baseline=baseline, mode=args.mode, state_path=args.state)
    server.serve_stdio()


if __name__ == "__main__":
    main()
