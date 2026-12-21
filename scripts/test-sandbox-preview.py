#!/usr/bin/env python3
"""Unit tests for scripts/omega-sandbox-preview.py (v5.0 Unified Tailscale Console)."""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path
import tempfile
import threading
import time
import unittest
from urllib.error import HTTPError
from urllib.request import Request, urlopen

REPO_ROOT = Path(__file__).resolve().parent.parent


def _load_preview():
    path = REPO_ROOT / "scripts" / "omega-sandbox-preview.py"
    spec = importlib.util.spec_from_file_location("omega_sandbox_preview", path)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


class SandboxPreviewTests(unittest.TestCase):
    def test_safe_resolve_blocks_traversal_hidden_and_disallowed_extensions(self) -> None:
        mod = _load_preview()
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            (root / "bracket.png").write_bytes(b"\x89PNG\r\n\x1a\n")
            (root / "led_demo.svg").write_text("<svg></svg>", encoding="utf-8")
            (root / ".secret.json").write_text("{}", encoding="utf-8")
            (root / "notes.sh").write_text("echo hi", encoding="utf-8")

            self.assertEqual(mod.safe_resolve_artifact(root, "bracket.png"), (root / "bracket.png").resolve())
            self.assertEqual(mod.safe_resolve_artifact(root, "led_demo.svg"), (root / "led_demo.svg").resolve())
            self.assertIsNone(mod.safe_resolve_artifact(root, "../etc/passwd"))
            self.assertIsNone(mod.safe_resolve_artifact(root, "sub/bracket.png"))
            self.assertIsNone(mod.safe_resolve_artifact(root, ".secret.json"))
            self.assertIsNone(mod.safe_resolve_artifact(root, "notes.sh"))

    def test_resolve_bind_host_never_defaults_to_public_wildcard(self) -> None:
        mod = _load_preview()
        host, source = mod.resolve_bind_host("auto")
        self.assertNotIn(host, {"0.0.0.0", "::"})
        self.assertIn(source, {"tailscale", "loopback-fallback"})

    def test_http_server_renders_gallery_hitl_approvals_and_kill_switch(self) -> None:
        mod = _load_preview()
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            root = base / "artifacts"
            root.mkdir()
            state_dir = base / "runtime"
            state_dir.mkdir()
            ks_path = state_dir / "KILL_SWITCH"

            (root / "omega-sandbox-w1-bracket.png").write_bytes(b"\x89PNG\r\n\x1a\nfake")
            (root / "omega-sandbox-w1-led_demo.svg").write_text("<svg><rect/></svg>", encoding="utf-8")
            (root / "omega-sandbox-w1-led_drc.json").write_text(
                json.dumps({"backend": "kicad6-pcbnew", "net_count": 3, "violations": 0}),
                encoding="utf-8",
            )

            now_ms = int(time.time() * 1000)
            ticket_approve = "11111111-1111-1111-1111-111111111111"
            ticket_deny = "22222222-2222-2222-2222-222222222222"
            (state_dir / "approvals.json").write_text(
                json.dumps(
                    {
                        "tickets": {
                            ticket_approve: {
                                "ticket_id": ticket_approve,
                                "server": "sandbox-mcp",
                                "tool": "sandbox_gui_action",
                                "reason": "Destructive key combo requires HITL",
                                "status": "pending",
                                "created_at_ms": now_ms,
                                "expires_at_ms": now_ms + 600_000,
                                "consumed": False,
                            },
                            ticket_deny: {
                                "ticket_id": ticket_deny,
                                "server": "sandbox-mcp",
                                "tool": "sandbox_exec_tool",
                                "reason": "Blocked command escalation",
                                "status": "pending",
                                "created_at_ms": now_ms - 1000,
                                "expires_at_ms": now_ms + 600_000,
                                "consumed": False,
                            },
                        }
                    }
                ),
                encoding="utf-8",
            )

            server = mod.ThreadingHTTPServer(
                ("127.0.0.1", 0),
                mod.make_handler(
                    root,
                    "127.0.0.1",
                    0,
                    "loopback-fallback",
                    state_dir=state_dir,
                    kill_switch_path=ks_path,
                ),
            )
            port = server.server_address[1]
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            try:
                # 1. HTML renders artifacts + HITL tickets + kill switch banner
                with urlopen(f"http://127.0.0.1:{port}/") as resp:
                    html_body = resp.read().decode("utf-8")
                    self.assertEqual(resp.status, 200)
                    self.assertIn("omega-sandbox-w1-bracket.png", html_body)
                    self.assertIn("omega-sandbox-w1-led_demo.svg", html_body)
                    self.assertIn("kicad6-pcbnew", html_body)
                    self.assertIn("sandbox-mcp/sandbox_gui_action", html_body)
                    self.assertIn("toggleKillSwitch", html_body)

                # 2. Artifacts & status endpoints
                with urlopen(f"http://127.0.0.1:{port}/api/artifacts") as resp:
                    api_data = json.loads(resp.read().decode("utf-8"))
                    self.assertTrue(api_data["ok"])
                    self.assertEqual(api_data["count"], 3)

                with urlopen(f"http://127.0.0.1:{port}/api/status") as resp:
                    status_data = json.loads(resp.read().decode("utf-8"))
                    self.assertTrue(status_data["ok"])
                    self.assertEqual(status_data["pending_approvals"], 2)
                    self.assertFalse(status_data["kill_switch"]["active"])

                # 3. Mobile one-tap kill-switch trip & clear
                with urlopen(Request(f"http://127.0.0.1:{port}/api/kill-switch/trip", method="POST")) as resp:
                    ks_tripped = json.loads(resp.read().decode("utf-8"))
                    self.assertTrue(ks_tripped["active"])
                    self.assertTrue(ks_path.exists())

                with urlopen(Request(f"http://127.0.0.1:{port}/api/kill-switch/clear", method="POST")) as resp:
                    ks_cleared = json.loads(resp.read().decode("utf-8"))
                    self.assertFalse(ks_cleared["active"])
                    self.assertFalse(ks_path.exists())

                # 4. Mobile one-tap HITL approve & deny + 409 conflict on replay
                with urlopen(
                    Request(f"http://127.0.0.1:{port}/api/approvals/{ticket_approve}/approve", method="POST")
                ) as resp:
                    approved = json.loads(resp.read().decode("utf-8"))
                    self.assertTrue(approved["ok"])
                    self.assertEqual(approved["ticket"]["status"], "approved")

                with self.assertRaises(HTTPError) as conflict_ctx:
                    urlopen(
                        Request(f"http://127.0.0.1:{port}/api/approvals/{ticket_approve}/approve", method="POST")
                    )
                self.assertEqual(conflict_ctx.exception.code, 409)

                with urlopen(
                    Request(f"http://127.0.0.1:{port}/api/approvals/{ticket_deny}/deny", method="POST")
                ) as resp:
                    denied = json.loads(resp.read().decode("utf-8"))
                    self.assertTrue(denied["ok"])
                    self.assertEqual(denied["ticket"]["status"], "denied")

                # 5. File serving & traversal defense
                with urlopen(f"http://127.0.0.1:{port}/files/omega-sandbox-w1-led_demo.svg") as resp:
                    self.assertEqual(resp.status, 200)
                    self.assertIn("image/svg+xml", resp.headers.get("Content-Type", ""))

                with self.assertRaises(HTTPError) as ctx:
                    urlopen(f"http://127.0.0.1:{port}/files/..%2Fetc%2Fpasswd")
                self.assertEqual(ctx.exception.code, 404)
            finally:
                server.shutdown()
                server.server_close()


if __name__ == "__main__":
    unittest.main()
