#!/usr/bin/env python3
"""Unit tests for scripts/omega-sandbox-mcp.py and desktop-eng sandbox profile."""

from __future__ import annotations

import importlib.util
import json
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent


def _load_mod(rel_path: str, name: str):
    path = REPO_ROOT / rel_path
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


class TestOmegaSandboxMCP(unittest.TestCase):
    def test_mcp_initialize_and_tools_list(self) -> None:
        mcp = _load_mod("scripts/omega-sandbox-mcp.py", "omega_sandbox_mcp")
        init_resp = mcp.handle_mcp_request({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})
        assert init_resp is not None
        self.assertEqual(init_resp["result"]["serverInfo"]["name"], "omega-sandbox-mcp")
        self.assertEqual(init_resp["result"]["protocolVersion"], mcp.MCP_PROTOCOL_VERSION)

        list_resp = mcp.handle_mcp_request({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}})
        assert list_resp is not None
        tool_names = {t["name"] for t in list_resp["result"]["tools"]}
        self.assertEqual(
            tool_names,
            {
                "sandbox_list_workers",
                "sandbox_exec_tool",
                "sandbox_gui_action",
                "sandbox_screenshot",
                "sandbox_export_video",
                "sandbox_run_engineering_task",
            },
        )

    def test_model_neutral_providers_never_expose_keys_to_sandbox(self) -> None:
        mcp = _load_mod("scripts/omega-sandbox-mcp.py", "omega_sandbox_mcp")
        for prov in ("openai", "deepseek", "kimi", "nvidia", "openrouter", "anthropic", "gemini", "ollama", "mock"):
            info = mcp.resolve_provider(prov)
            self.assertEqual(info["provider"], prov)
            self.assertEqual(info["sandbox_credential_exposure"], "ZERO (host-only routing)")
        with self.assertRaises(ValueError):
            mcp.resolve_provider("unknown-vendor")

    def test_container_exec_allowlist_and_secret_block(self) -> None:
        mcp = _load_mod("scripts/omega-sandbox-mcp.py", "omega_sandbox_mcp")
        res = mcp.tool_sandbox_exec_tool("omega-sandbox-w1-19222", ["openscad", "--version"], dry_run=True)
        self.assertTrue(res["ok"])
        with self.assertRaises(ValueError):
            mcp.tool_sandbox_exec_tool("arbitrary-container", ["openscad", "--version"], dry_run=True)
        with self.assertRaises(ValueError):
            mcp.tool_sandbox_exec_tool("omega-sandbox-w1-19222", ["bash", "-c", "whoami"], dry_run=True)
        with self.assertRaises(ValueError):
            mcp.tool_sandbox_exec_tool("omega-sandbox-w1-19222", ["python3", "-c", "print(OPENAI_API_KEY)"], dry_run=True)

    def test_gui_action_approval_gate_fail_closed(self) -> None:
        mcp = _load_mod("scripts/omega-sandbox-mcp.py", "omega_sandbox_mcp")
        blocked = mcp.tool_sandbox_gui_action("omega-sandbox-w1-19222", "key", "alt+F4", approved=False, dry_run=True)
        self.assertFalse(blocked["ok"])
        self.assertTrue(blocked["approval_required"])

        allowed = mcp.tool_sandbox_gui_action("omega-sandbox-w1-19222", "key", "alt+F4", approved=True, dry_run=True)
        self.assertTrue(allowed["ok"])

    def test_engineering_presets_dry_run_via_mcp_tools_call(self) -> None:
        mcp = _load_mod("scripts/omega-sandbox-mcp.py", "omega_sandbox_mcp")
        for preset in ("cad_bracket_3d", "pcb_led_board", "geo_streetview_probe"):
            resp = mcp.handle_mcp_request(
                {
                    "jsonrpc": "2.0",
                    "id": 9,
                    "method": "tools/call",
                    "params": {
                        "name": "sandbox_run_engineering_task",
                        "arguments": {"preset": preset, "provider": "deepseek", "dry_run": True},
                    },
                }
            )
            assert resp is not None
            self.assertFalse(resp["result"]["isError"])
            payload = json.loads(resp["result"]["content"][0]["text"])
            self.assertTrue(payload["ok"])
            self.assertEqual(payload["preset"], preset)
            self.assertEqual(payload["provider"]["provider"], "deepseek")

    def test_desktop_eng_profile_and_dockerfile_invariants(self) -> None:
        fleet = _load_mod("scripts/omega-sandbox-fleet.py", "omega_sandbox_fleet")
        image, dockerfile = fleet.resolve_profile_image("desktop-eng", None)
        self.assertEqual(image, "omega-sandbox-eng:v4.4.0")
        self.assertTrue(dockerfile.exists())
        df_text = dockerfile.read_text(encoding="utf-8")
        self.assertIn("FROM omega-sandbox:v4.4.0", df_text)
        self.assertIn("openscad", df_text)
        self.assertIn("solvespace", df_text)
        self.assertIn("kicad", df_text)
        self.assertIn("xdotool", df_text)
        self.assertIn("USER omega", df_text)
        self.assertIn("WORKDIR /tmp", df_text)


    def test_tmpfs_io_avoids_docker_cp_and_supports_kicad6_and_7(self) -> None:
        src = (REPO_ROOT / "scripts" / "omega-sandbox-mcp.py").read_text(encoding="utf-8")
        self.assertNotIn('"docker", "cp"', src)
        self.assertIn("def _write_container_bytes", src)
        self.assertIn("def _read_container_bytes", src)
        self.assertIn("import pcbnew", src)
        self.assertIn('shutil.which("kicad-cli")', src)
        self.assertIn("(version 20211014)", src)
        self.assertNotIn("(stroke (width", src)

if __name__ == "__main__":
    unittest.main()
