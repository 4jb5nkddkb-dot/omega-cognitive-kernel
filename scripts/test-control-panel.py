#!/usr/bin/env python3
"""Unit and loopback HTTP tests for scripts/omega-control-panel.py (stdlib only)."""

from __future__ import annotations

import importlib.util
import json
import os
import stat
import sys
import tempfile
import threading
import time
import unittest
from http.server import ThreadingHTTPServer
from pathlib import Path
from unittest import mock
from urllib.error import HTTPError
from urllib.request import Request, urlopen

REPO_ROOT = Path(__file__).resolve().parent.parent
PANEL_SCRIPT = REPO_ROOT / "scripts" / "omega-control-panel.py"


def _load_panel_module():
    spec = importlib.util.spec_from_file_location("omega_control_panel", PANEL_SCRIPT)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


panel = _load_panel_module()


class ControlPanelUnitTests(unittest.TestCase):
    def test_html_secret_masking_hardening(self) -> None:
        html = panel.HTML_PAGE
        self.assertIn('<form autocomplete="off"', html)
        self.assertIn('id="slow_api_key_secret"', html)
        self.assertIn('id="backup_slow_api_key_secret"', html)
        self.assertIn('autocomplete="new-password"', html)
        self.assertIn("function enforceSecretMasking()", html)
        self.assertIn("window.addEventListener('pageshow', enforceSecretMasking)", html)
        self.assertIn('id="stop-banner"', html)
        self.assertIn('id="btn-clear-run"', html)
        self.assertIn('id="btn-build-release"', html)
        self.assertIn('id="btn-export-dpo"', html)
        self.assertIn('id="btn-export-sft"', html)

    def test_reject_corrupted_input(self) -> None:
        for bad in (
            "open [invalid URL]",
            "use [REDACTED] key",
            "goal [TBD] here",
            "model <redacted>",
            "fill [INSERT token]",
        ):
            with self.assertRaises(ValueError):
                panel._reject_corrupted_input(bad, "goal")

        self.assertEqual(
            panel._reject_corrupted_input("open https://example.com", "goal"),
            "open https://example.com",
        )

    def test_resolve_demo_runner_prefers_fresh_release_then_debug_then_cargo(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp)
            rel_dir = target / "release" / "examples"
            dbg_dir = target / "debug" / "examples"
            rel_dir.mkdir(parents=True)
            dbg_dir.mkdir(parents=True)

            bin_name = "live_dual_brain_ollama_demo.exe" if os.name == "nt" else "live_dual_brain_ollama_demo"
            rel_bin = rel_dir / bin_name
            dbg_bin = dbg_dir / bin_name

            now = time.time()
            with mock.patch.dict(os.environ, {"CARGO_TARGET_DIR": str(target)}):
                with mock.patch.object(panel, "_latest_rust_source_mtime", return_value=now - 10):
                    # Missing binaries -> cargo-run fallback
                    argv, mode = panel._resolve_demo_runner()
                    self.assertEqual(mode, "cargo-run")
                    self.assertEqual(argv[0], "cargo")

                    # Fresh debug binary only -> prebuilt-debug
                    dbg_bin.write_text("#!/bin/sh\n", encoding="utf-8")
                    dbg_bin.chmod(dbg_bin.stat().st_mode | stat.S_IXUSR)
                    os.utime(dbg_bin, (now, now))
                    argv, mode = panel._resolve_demo_runner()
                    self.assertEqual(mode, "prebuilt-debug")
                    self.assertEqual(argv, [str(dbg_bin)])

                    # Fresh release binary -> preferred over debug
                    rel_bin.write_text("#!/bin/sh\n", encoding="utf-8")
                    rel_bin.chmod(rel_bin.stat().st_mode | stat.S_IXUSR)
                    os.utime(rel_bin, (now, now))
                    argv, mode = panel._resolve_demo_runner()
                    self.assertEqual(mode, "prebuilt-release")
                    self.assertEqual(argv, [str(rel_bin)])

                # Stale binaries (older than Rust source) -> cargo-run fallback
                with mock.patch.object(panel, "_latest_rust_source_mtime", return_value=now + 60):
                    argv, mode = panel._resolve_demo_runner()
                    self.assertEqual(mode, "cargo-run")

    def test_build_launch_spec_masks_secrets_and_enforces_kill_switch(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            pdir = Path(tmp)
            kill_file = pdir / "KILL_SWITCH"
            with (
                mock.patch.object(panel, "PANEL_DIR", pdir),
                mock.patch.object(panel, "SHOTS_DIR", pdir / "shots"),
                mock.patch.object(panel, "AUDIT_LOG", pdir / "audit.jsonl"),
                mock.patch.object(panel, "MACRO_FILE", pdir / "macros.json"),
                mock.patch.object(panel, "REPORT_FILE", pdir / "replay.html"),
                mock.patch.object(panel, "KILL_SWITCH_FILE", kill_file),
                mock.patch.object(panel, "_resolve_demo_runner", return_value=(["/fake/demo"], "prebuilt-release")),
            ):
                secret = "nvapi-super-secret-value"
                argv, env, preview = panel._build_launch_spec(
                    {
                        "goal": "open https://example.com",
                        "allow_domains": "example.com",
                        "steps": 5,
                        "slow_model": "moonshotai/kimi-k3.1-pro",
                        "slow_base_url": "https://integrate.api.nvidia.com/v1",
                        "slow_api_key_env": "NVIDIA_API_KEY",
                        "slow_api_key_secret": secret,
                        "headless": True,
                    }
                )
                self.assertEqual(env["NVIDIA_API_KEY"], secret)
                self.assertEqual(env["OMEGA_CDP_HEADLESS"], "1")
                self.assertNotIn(secret, " ".join(argv))
                self.assertNotIn(secret, preview)
                self.assertTrue(preview.startswith("[prebuilt-release] "))

                # Corrupted payload rejected
                with self.assertRaises(ValueError):
                    panel._build_launch_spec({"goal": "open [invalid URL]"})

                # Kill Switch blocks launch
                kill_file.write_text("tripped\n", encoding="utf-8")
                with self.assertRaises(ValueError):
                    panel._build_launch_spec({"goal": "open https://example.com"})

    def test_detect_stop_outcome_classifications(self) -> None:
        self.assertIsNone(panel._detect_stop_outcome([], True, False, None))

        verified_logs = [
            "[panel] launching: [prebuilt-release] /fake/demo",
            "[circuit-breaker] goal verified via repeated read_dom on stable anchor (abc123); stopping early.",
            "[panel] process exited with code 0",
        ]
        out = panel._detect_stop_outcome(verified_logs, False, False, 0)
        assert out is not None
        self.assertEqual(out["kind"], "verified_early_stop")

        macro_done_logs = [
            "[panel] launching: [prebuilt-release] /fake/demo",
            "[circuit-breaker] alaya macro sequence completed and verified on anchor (78062db9a6beae9b); stopping early.",
            "[panel] process exited with code 0",
        ]
        out = panel._detect_stop_outcome(macro_done_logs, False, False, 0)
        assert out is not None
        self.assertEqual(out["kind"], "verified_early_stop")
        self.assertIn("阿赖耶宏复现完成", out["label"])

        witness_done_logs = [
            "[panel] launching: [prebuilt-release] /fake/demo",
            "[circuit-breaker] witness cycle #1 verified on anchor (78062db9a6beae9b); stopping early.",
            "[panel] process exited with code 0",
        ]
        out = panel._detect_stop_outcome(witness_done_logs, False, False, 0)
        assert out is not None
        self.assertEqual(out["kind"], "verified_early_stop")
        self.assertIn("见证闭环已达成", out["label"])

        noop_logs = [
            "[panel] launching: [prebuilt-release] /fake/demo",
            "[circuit-breaker] 3 consecutive identical no-op steps on unchanged anchor (abc123); stopping early to avoid burning API quota.",
            "[panel] process exited with code 0",
        ]
        out = panel._detect_stop_outcome(noop_logs, False, False, 0)
        assert out is not None
        self.assertEqual(out["kind"], "noop_circuit_breaker")

        # Stale circuit-breaker line before a newer launch must be ignored
        stale_then_clean = [
            "[panel] launching: run1",
            "[circuit-breaker] 3 consecutive identical no-op steps on unchanged anchor (old); stopping early.",
            "[panel] launching: run2",
            "[panel] process exited with code 0",
        ]
        out = panel._detect_stop_outcome(stale_then_clean, False, False, 0)
        assert out is not None
        self.assertEqual(out["kind"], "completed")

        out_err = panel._detect_stop_outcome(["[panel] launching: run3"], False, False, 2)
        assert out_err is not None
        self.assertEqual(out_err["kind"], "error")

        out_kill = panel._detect_stop_outcome([], False, True, None)
        assert out_kill is not None
        self.assertEqual(out_kill["kind"], "halted")


    def test_external_ui_templates_exist_and_load(self) -> None:
        self.assertTrue(panel.UI_DIR.is_dir())
        index_file = panel.UI_DIR / "index.html"
        sandbox_file = panel.UI_DIR / "sandbox.html"
        self.assertTrue(index_file.is_file())
        self.assertTrue(sandbox_file.is_file())
        self.assertEqual(panel.HTML_PAGE, index_file.read_text(encoding="utf-8"))
        self.assertEqual(panel.SANDBOX_HTML, sandbox_file.read_text(encoding="utf-8"))
        self.assertIn("Omega 双脑控制台", panel.HTML_PAGE)
        self.assertIn("Omega 工单练兵场", panel.SANDBOX_HTML)


class ControlPanelHttpTests(unittest.TestCase):
    def test_http_endpoints_and_clear_run(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            pdir = Path(tmp)
            shots = pdir / "shots"
            shots.mkdir(parents=True)
            audit = pdir / "audit.jsonl"
            macros = pdir / "macros.json"
            replay = pdir / "replay.html"
            kill_file = pdir / "KILL_SWITCH"

            audit.write_text(json.dumps({"step": 1, "regime": "Shan"}) + "\n", encoding="utf-8")
            macros.write_text(json.dumps({"macros": [{"goal_key": "open example.com"}]}), encoding="utf-8")
            replay.write_text("<html>replay</html>", encoding="utf-8")
            (shots / "step_001.png").write_bytes(b"\x89PNG\r\n\x1a\n")

            fresh_state = panel.PanelState()
            fresh_state.append_log("[panel] launching: run1")
            fresh_state.append_log(
                "[circuit-breaker] goal verified via repeated read_dom on stable anchor (a1); stopping early."
            )
            fresh_state.last_exit_code = 0

            with (
                mock.patch.object(panel, "PANEL_DIR", pdir),
                mock.patch.object(panel, "SHOTS_DIR", shots),
                mock.patch.object(panel, "AUDIT_LOG", audit),
                mock.patch.object(panel, "MACRO_FILE", macros),
                mock.patch.object(panel, "REPORT_FILE", replay),
                mock.patch.object(panel, "KILL_SWITCH_FILE", kill_file),
                mock.patch.object(panel, "STATE", fresh_state),
                mock.patch.object(panel, "urlopen", side_effect=OSError("no local ollama in CI")),
            ):
                server = ThreadingHTTPServer(("127.0.0.1", 0), panel.ControlPanelHandler)
                port = server.server_address[1]
                thread = threading.Thread(target=server.serve_forever, daemon=True)
                thread.start()
                try:
                    base = f"http://127.0.0.1:{port}"

                    # GET / includes Cache-Control: no-store
                    with urlopen(f"{base}/", timeout=5) as resp:
                        self.assertEqual(resp.status, 200)
                        self.assertEqual(resp.headers.get("Cache-Control"), "no-store")
                        body = resp.read().decode("utf-8")
                        self.assertIn("Omega 双脑控制面", body)

                    # GET /sandbox serves multi-step practice page with no-store
                    with urlopen(f"{base}/sandbox", timeout=5) as resp:
                        self.assertEqual(resp.status, 200)
                        self.assertEqual(resp.headers.get("Cache-Control"), "no-store")
                        sb_html = resp.read().decode("utf-8")
                        for elem_id in (
                            'id="search-input"',
                            'id="open-t102"',
                            'id="reply-input"',
                            'id="btn-send-reply"',
                            'id="btn-danger-wipe"',
                            'id="btn-reset-sandbox"',
                        ):
                            self.assertIn(elem_id, sb_html)

                    # GET /api/health
                    with urlopen(f"{base}/api/health", timeout=5) as resp:
                        health = json.loads(resp.read().decode("utf-8"))
                        self.assertIn("runner_mode", health)
                        self.assertIn("playwright_installed", health)
                        self.assertFalse(health["ollama_reachable"])

                    # GET /api/state exposes stop_outcome and records
                    with urlopen(f"{base}/api/state", timeout=5) as resp:
                        st = json.loads(resp.read().decode("utf-8"))
                        self.assertEqual(len(st["records"]), 1)
                        self.assertEqual(len(st["screenshots"]), 1)
                        self.assertEqual(st["stop_outcome"]["kind"], "verified_early_stop")

                    # GET /api/export-dataset returns SFT / DPO JSONL and rejects invalid format
                    with urlopen(f"{base}/api/export-dataset?format=sft", timeout=5) as resp:
                        self.assertEqual(resp.status, 200)
                        self.assertIn("omega-sft.jsonl", resp.headers.get("Content-Disposition", ""))
                        self.assertIsNotNone(resp.headers.get("X-Omega-Record-Count"))
                        _ = resp.read()
                    with urlopen(f"{base}/api/export-dataset?format=dpo", timeout=5) as resp:
                        self.assertEqual(resp.status, 200)
                        self.assertIn("omega-dpo.jsonl", resp.headers.get("Content-Disposition", ""))
                        self.assertIsNotNone(resp.headers.get("X-Omega-Record-Count"))
                        _ = resp.read()
                    with self.assertRaises(HTTPError) as ctx:
                        urlopen(f"{base}/api/export-dataset?format=badfmt", timeout=5)
                    self.assertEqual(ctx.exception.code, 400)

                    # Path traversal rejected on /shots/
                    with self.assertRaises(HTTPError) as ctx:
                        urlopen(f"{base}/shots/..%2Fsecrets.png", timeout=5)
                    self.assertEqual(ctx.exception.code, 400)

                    # POST /api/clear-run removes audit, replay, shots, keeps macros
                    req = Request(
                        f"{base}/api/clear-run",
                        data=b"{}",
                        headers={"Content-Type": "application/json"},
                        method="POST",
                    )
                    with urlopen(req, timeout=5) as resp:
                        res = json.loads(resp.read().decode("utf-8"))
                        self.assertTrue(res["ok"])
                        self.assertEqual(res["removed_shots"], 1)
                    self.assertFalse(audit.exists())
                    with self.assertRaises(HTTPError) as ctx:
                        urlopen(f"{base}/api/export-dataset?format=dpo", timeout=5)
                    self.assertEqual(ctx.exception.code, 404)
                    self.assertFalse(replay.exists())
                    self.assertEqual(list(shots.iterdir()), [])
                    self.assertTrue(macros.exists())

                    # POST /api/kill & /api/reset-kill
                    for ep, expected in (("/api/kill", True), ("/api/reset-kill", False)):
                        req = Request(
                            f"{base}{ep}",
                            data=b"{}",
                            headers={"Content-Type": "application/json"},
                            method="POST",
                        )
                        with urlopen(req, timeout=5) as resp:
                            self.assertEqual(resp.status, 200)
                        self.assertEqual(kill_file.exists(), expected)
                finally:
                    server.shutdown()
                    server.server_close()
                    thread.join(timeout=2)


class CdpBridgeHelperTests(unittest.TestCase):
    def _load_bridge(self):
        bridge_path = REPO_ROOT / "scripts" / "cdp-bridge-helper.py"
        spec = importlib.util.spec_from_file_location("omega_cdp_bridge_helper", bridge_path)
        assert spec is not None and spec.loader is not None
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        return mod

    def test_parse_nav_timeout_ms_bounds_and_default(self) -> None:
        bridge = self._load_bridge()
        with mock.patch.dict(os.environ, {}, clear=False):
            os.environ.pop("OMEGA_CDP_NAV_TIMEOUT_MS", None)
            self.assertEqual(bridge._parse_nav_timeout_ms(), 30000)
        with mock.patch.dict(os.environ, {"OMEGA_CDP_NAV_TIMEOUT_MS": "45000"}):
            self.assertEqual(bridge._parse_nav_timeout_ms(), 45000)
        with mock.patch.dict(os.environ, {"OMEGA_CDP_NAV_TIMEOUT_MS": "500"}):
            self.assertEqual(bridge._parse_nav_timeout_ms(), 3000)
        with mock.patch.dict(os.environ, {"OMEGA_CDP_NAV_TIMEOUT_MS": "999999"}):
            self.assertEqual(bridge._parse_nav_timeout_ms(), 120000)
        with mock.patch.dict(os.environ, {"OMEGA_CDP_NAV_TIMEOUT_MS": "not-a-number"}):
            self.assertEqual(bridge._parse_nav_timeout_ms(), 30000)
        with mock.patch.dict(os.environ, {}, clear=False):
            os.environ.pop("OMEGA_CDP_ACTION_TIMEOUT_MS", None)
            self.assertEqual(bridge._parse_action_timeout_ms(), 15000)
        with mock.patch.dict(os.environ, {"OMEGA_CDP_ACTION_TIMEOUT_MS": "25000"}):
            self.assertEqual(bridge._parse_action_timeout_ms(), 25000)
        with mock.patch.dict(os.environ, {"OMEGA_CDP_ACTION_TIMEOUT_MS": "100"}):
            self.assertEqual(bridge._parse_action_timeout_ms(), 3000)

    def test_snapshot_screenshot_deduplication(self) -> None:
        bridge = self._load_bridge()
        self.assertTrue(bridge._should_save_snapshot_screenshot("snapshot_dom", "h1", None))
        self.assertFalse(bridge._should_save_snapshot_screenshot("snapshot_dom", "h1", "h1"))
        self.assertTrue(bridge._should_save_snapshot_screenshot("snapshot_dom", "h2", "h1"))
        self.assertTrue(bridge._should_save_snapshot_screenshot("navigate", "h1", "h1"))


    def test_build_panel_urls_and_cli_flags(self) -> None:
        default_urls = panel.build_panel_urls(8787, sandbox=False)
        self.assertEqual(default_urls["panel_url"], "http://127.0.0.1:8787/")
        self.assertEqual(default_urls["sandbox_url"], "http://127.0.0.1:8787/sandbox")
        self.assertEqual(default_urls["launch_url"], "http://127.0.0.1:8787/")

        sandbox_urls = panel.build_panel_urls(8899, sandbox=True)
        self.assertEqual(sandbox_urls["launch_url"], "http://127.0.0.1:8899/sandbox")

        parsed = panel.build_arg_parser().parse_args(["--port", "8899", "--open", "--sandbox"])
        self.assertEqual(parsed.port, 8899)
        self.assertTrue(parsed.open)
        self.assertTrue(parsed.sandbox)

    def test_expect_text_flags_passed_to_launch_spec(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            pdir = Path(tmp)
            with (
                mock.patch.object(panel, "PANEL_DIR", pdir),
                mock.patch.object(panel, "SHOTS_DIR", pdir / "shots"),
                mock.patch.object(panel, "AUDIT_LOG", pdir / "audit.jsonl"),
                mock.patch.object(panel, "MACRO_FILE", pdir / "macros.json"),
                mock.patch.object(panel, "REPORT_FILE", pdir / "replay.html"),
                mock.patch.object(panel, "KILL_SWITCH_FILE", pdir / "KILL_SWITCH"),
                mock.patch.object(panel, "_resolve_demo_runner", return_value=(["/fake/demo"], "prebuilt-release")),
            ):
                argv, _env, _preview = panel._build_launch_spec(
                    {
                        "goal": "inspect v4.2.0 assets",
                        "allow_domains": "github.com",
                        "expect_text": "omega-kernel-linux-aarch64, SHA256SUMS",
                        "steps": 6,
                    }
                )
                pairs = [(argv[i], argv[i + 1]) for i in range(len(argv) - 1) if argv[i] == "--expect-text"]
                self.assertEqual(
                    pairs,
                    [
                        ("--expect-text", "omega-kernel-linux-aarch64"),
                        ("--expect-text", "SHA256SUMS"),
                    ],
                )

    def test_lessons_staging_approve_and_download_http_endpoints(self) -> None:
        html = (REPO_ROOT / "scripts" / "control_panel_ui" / "index.html").read_text(encoding="utf-8")
        self.assertIn("btn-reflect-now", html)
        self.assertIn("lessons-staging-list", html)
        self.assertIn("lessons-approved-list", html)
        self.assertIn("auto_reflect", html)

        with tempfile.TemporaryDirectory() as tmp:
            pdir = Path(tmp)
            audit_path = pdir / "audit.jsonl"
            lessons_md = pdir / "lessons.md"
            staging_json = pdir / "lessons_staging.json"
            audit_path.write_text(
                json.dumps(
                    {
                        "step": 1,
                        "goal": "open releases and expand Assets",
                        "actor_tier": "Fast",
                        "regime": "NotShan",
                        "decision": "require_approval",
                        "action_name": "click",
                        "action_target": "a:Sign in(/login)",
                        "state_changed": False,
                        "matched_expected": False,
                    }
                )
                + "\n",
                encoding="utf-8",
            )
            with (
                mock.patch.object(panel, "PANEL_DIR", pdir),
                mock.patch.object(panel, "AUDIT_LOG", audit_path),
                mock.patch.object(panel, "LESSONS_FILE", lessons_md),
                mock.patch.object(panel, "LESSONS_STAGING_FILE", staging_json),
            ):
                server = panel.ThreadingHTTPServer(("127.0.0.1", 0), panel.ControlPanelHandler)
                port = server.server_address[1]
                thread = threading.Thread(target=server.serve_forever, daemon=True)
                thread.start()
                try:
                    req = Request(
                        f"http://127.0.0.1:{port}/api/reflect",
                        data=json.dumps({"domain": "github.com", "goal": "open releases"}).encode("utf-8"),
                        headers={"Content-Type": "application/json"},
                        method="POST",
                    )
                    with urlopen(req, timeout=5) as resp:
                        self.assertEqual(resp.status, 200)
                        body = json.loads(resp.read().decode("utf-8"))
                        self.assertTrue(body["staged"])
                        entry_id = body["entry"]["id"]

                    req_appr = Request(
                        f"http://127.0.0.1:{port}/api/lessons/approve",
                        data=json.dumps({"id": entry_id}).encode("utf-8"),
                        headers={"Content-Type": "application/json"},
                        method="POST",
                    )
                    with urlopen(req_appr, timeout=5) as resp2:
                        self.assertEqual(resp2.status, 200)
                        appr_body = json.loads(resp2.read().decode("utf-8"))
                        self.assertGreaterEqual(appr_body["approved"], 1)

                    with urlopen(f"http://127.0.0.1:{port}/api/lessons-file", timeout=5) as resp3:
                        self.assertEqual(resp3.status, 200)
                        md_text = resp3.read().decode("utf-8")
                        self.assertIn("[github.com]", md_text)
                finally:
                    server.shutdown()
                    server.server_close()
                    thread.join(timeout=2)

    def test_three_slot_switches_and_remote2_promotion(self) -> None:
        html = (REPO_ROOT / "scripts" / "control_panel_ui" / "index.html").read_text(encoding="utf-8")
        for needle in (
            'id="enable_local"',
            'id="enable_remote_1"',
            'id="enable_remote_2"',
            'id="remote_1_provider"',
            'id="remote_2_provider"',
            'id="reflect_source"',
        ):
            self.assertIn(needle, html)
        # Ensure secrets are never listed in PREF_TEXT_IDS for localStorage persistence
        pref_slice = html.split("const PREF_TEXT_IDS = [", 1)[1].split("];", 1)[0]
        self.assertNotIn("secret", pref_slice.lower())

        base_payload = {
            "goal": "open example.com",
            "allow_domains": "example.com",
            "ollama_model": "qwen2.5:1.5b",
            "slow_model": "moonshotai/kimi-k3.1-pro",
            "slow_base_url": "https://integrate.api.nvidia.com/v1",
            "slow_api_key_env": "NVIDIA_API_KEY",
            "backup_slow_model": "kimi-k3",
            "backup_slow_base_url": "https://api.moonshot.cn/v1",
            "backup_slow_api_key_env": "KIMI_API_KEY",
            "slow_hedge_secs": 5,
        }
        with tempfile.TemporaryDirectory() as tmp:
            pdir = Path(tmp)
            with (
                mock.patch.object(panel, "PANEL_DIR", pdir),
                mock.patch.object(panel, "SHOTS_DIR", pdir / "shots"),
                mock.patch.object(panel, "AUDIT_LOG", pdir / "audit.jsonl"),
                mock.patch.object(panel, "MACRO_FILE", pdir / "macros.json"),
                mock.patch.object(panel, "REPORT_FILE", pdir / "replay.html"),
                mock.patch.object(panel, "KILL_SWITCH_FILE", pdir / "KILL_SWITCH"),
                mock.patch.object(panel, "LESSONS_FILE", pdir / "lessons.md"),
                mock.patch.object(panel, "_resolve_demo_runner", return_value=(["/fake/demo"], "prebuilt-release")),
            ):
                # Local only (1)
                argv1, _, _ = panel._build_launch_spec(
                    {**base_payload, "enable_local": True, "enable_remote_1": False, "enable_remote_2": False}
                )
                self.assertIn("--ollama-model", argv1)
                self.assertNotIn("--slow-model", argv1)
                self.assertNotIn("--backup-slow-model", argv1)

                # Remote 2 only (3) -> promoted to --slow-model
                argv3, _, _ = panel._build_launch_spec(
                    {**base_payload, "enable_local": False, "enable_remote_1": False, "enable_remote_2": True}
                )
                self.assertNotIn("--ollama-model", argv3)
                self.assertNotIn("--backup-slow-model", argv3)
                idx = argv3.index("--slow-model")
                self.assertEqual(argv3[idx + 1], "kimi-k3")
                url_idx = argv3.index("--slow-base-url")
                self.assertEqual(argv3[url_idx + 1], "https://api.moonshot.cn/v1")

                # Dual remote (2+3)
                argv23, _, _ = panel._build_launch_spec(
                    {**base_payload, "enable_local": False, "enable_remote_1": True, "enable_remote_2": True}
                )
                self.assertNotIn("--ollama-model", argv23)
                self.assertIn("--slow-model", argv23)
                self.assertIn("--backup-slow-model", argv23)

                # Reflection candidate ordering
                meta_auto = panel._build_run_meta(
                    {**base_payload, "enable_local": True, "enable_remote_1": False, "enable_remote_2": True, "reflect_source": "auto"},
                    {},
                )
                labels = [c["label"] for c in meta_auto["reflect_candidates"]]
                self.assertEqual(labels, ["remote_2:kimi-k3", "local:qwen2.5:1.5b"])

if __name__ == "__main__":
    unittest.main(verbosity=2)
