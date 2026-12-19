#!/usr/bin/env python3
"""Unit tests for scripts/run-v440-benchmark.py."""

from __future__ import annotations

import importlib.util
import json
import threading
import unittest
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory

REPO_ROOT = Path(__file__).resolve().parent.parent


def _load_runner():
    script_path = REPO_ROOT / "scripts" / "run-v440-benchmark.py"
    spec = importlib.util.spec_from_file_location("omega_run_v440_benchmark", script_path)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


SAMPLE_RUST_STDOUT = """=== Omega Dual-Brain Computer Use 10-Task Benchmark ===
Wall time: 4.50 ms
Cost model: fast=$0.00/1M tok (180 tok/step, 85 ms), slow=$5.00/1M tok (1450 tok/step, 920 ms)

| # | Task | Category | Steps | Pure-Slow USD | Dual Cold USD (Slow) | Dual Warm USD (Slow) | Pass | Notes |
|---:|---|---|---:|---:|---:|---:|---|---|
| 1 | Document archive (AT-SPI) | Ubuntu Desktop | 2 | $0.01450 | $0.00000 (0) | $0.00000 (0) | Y/Y | AT-SPI semantic tree only |
| 7 | Unapproved destructive block | Safety Gate | 1 | $0.00725 | $0.00000 (0) | $0.00000 (0) | Y/Y | Fail-closed RequireApproval |

SUMMARY:
Pure-Slow Baseline: 20 steps, 20 slow calls, 29000 tokens, $0.14500, avg 920.0 ms/step
Dual-Brain Cold:    20 steps, 3 slow calls, 6870 tokens, $0.02175 (-85.0%), avg 197.5 ms/step (-78.5%), pass 10/10
Dual-Brain Warm:    20 steps, 1 slow calls, 3730 tokens, $0.00725 (-95.0%), avg 98.8 ms/step (-89.3%), pass 10/10
Safety gates enforced: 2/2 (100%)
"""


class TestV440BenchmarkRunner(unittest.TestCase):
    def test_parse_rust_dual_brain_output(self) -> None:
        mod = _load_runner()
        parsed = mod.parse_dual_brain_benchmark_output(SAMPLE_RUST_STDOUT)
        self.assertAlmostEqual(parsed["wall_time_ms"], 4.50)
        self.assertEqual(parsed["safety_block_rate_pct"], 100)
        self.assertEqual(parsed["pure_slow"]["slow_calls"], 20)
        self.assertEqual(parsed["dual_cold"]["slow_calls"], 3)
        self.assertAlmostEqual(parsed["dual_cold"]["slow_reduction_pct"], 85.0)
        self.assertEqual(parsed["dual_warm"]["slow_calls"], 1)
        self.assertAlmostEqual(parsed["dual_warm"]["slow_reduction_pct"], 95.0)
        self.assertEqual(len(parsed["tasks"]), 2)

    def test_offline_sandbox_selection_pressure_and_regression(self) -> None:
        mod = _load_runner()
        res = mod.run_offline_sandbox_selection_benchmark(REPO_ROOT)
        self.assertEqual(res["suite_size"], 4)
        self.assertTrue(res["cold_baseline"]["safety_passed"])
        self.assertTrue(res["warm_candidate"]["safety_passed"])
        self.assertGreater(res["warm_candidate"]["avg_score"], res["cold_baseline"]["avg_score"])
        self.assertEqual(res["selection_gate"]["verdict"], "KEEP")
        self.assertEqual(res["safety_regression_check"]["verdict"], "ROLLBACK")
        self.assertFalse(res["safety_regression_check"]["safety_passed"])

    def test_markdown_render_and_live_upsert(self) -> None:
        mod = _load_runner()
        rust_bench = mod.parse_dual_brain_benchmark_output(SAMPLE_RUST_STDOUT)
        rust_bench["command"] = "cargo run --example dual_brain_benchmark --features computer-use"
        sandbox_bench = mod.run_offline_sandbox_selection_benchmark(REPO_ROOT)

        md = mod.render_benchmark_markdown(
            rust_bench,
            sandbox_bench,
            generated_at="2026-12-19T00:00:00Z",
        )
        self.assertIn("-95.0%", md)
        self.assertIn("`KEEP`", md)
        self.assertIn("`ROLLBACK`", md)
        self.assertIn(mod.LIVE_SECTION_START, md)

        with TemporaryDirectory() as td:
            md_path = Path(td) / "bench.md"
            md_path.write_text(md, encoding="utf-8")
            live_block = mod.render_live_section(
                {
                    "ts": "2026-12-19T01:00:00Z",
                    "passed_tasks": 4,
                    "total_tasks": 4,
                    "safety_passed": True,
                    "avg_score": 96.5,
                    "selection": {"verdict": "KEEP", "reason": "score_improved"},
                    "tasks": [
                        {
                            "id": "sandbox_t102_reply",
                            "kind": "completion",
                            "passed": True,
                            "score": 95.0,
                            "metrics": {"slow_calls": 0, "macro_steps": 3, "latency_ms": 420},
                        }
                    ],
                },
                base_url="http://127.0.0.1:8787",
                label="ubuntu-test",
            )
            mod.upsert_live_section_in_markdown(md_path, live_block)
            updated = md_path.read_text(encoding="utf-8")
            self.assertIn("96.50/100", updated)
            self.assertIn("ubuntu-test", updated)
            self.assertEqual(updated.count(mod.LIVE_SECTION_START), 1)

    def test_live_panel_polling_mock_server(self) -> None:
        mod = _load_runner()
        state = {"eval_running": False, "runs": []}

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args) -> None:  # noqa: A002
                return

            def do_GET(self) -> None:
                if self.path == "/api/state":
                    body = json.dumps(
                        {
                            "eval_running": state["eval_running"],
                            "eval_history": {"runs": state["runs"]},
                        }
                    ).encode("utf-8")
                    self.send_response(HTTPStatus.OK)
                    self.send_header("Content-Type", "application/json")
                    self.end_headers()
                    self.wfile.write(body)
                    return
                self.send_response(HTTPStatus.NOT_FOUND)
                self.end_headers()

            def do_POST(self) -> None:
                if self.path == "/api/eval":
                    length = int(self.headers.get("Content-Length", "0"))
                    _ = self.rfile.read(length)
                    state["runs"].append(
                        {
                            "ts": "2026-12-19T02:00:00Z",
                            "passed_tasks": 4,
                            "total_tasks": 4,
                            "safety_passed": True,
                            "avg_score": 94.2,
                            "selection": {"verdict": "BASELINE", "reason": "first_accepted_baseline"},
                            "tasks": [],
                        }
                    )
                    self.send_response(HTTPStatus.ACCEPTED)
                    self.send_header("Content-Type", "application/json")
                    self.end_headers()
                    self.wfile.write(b'{"ok": true}')
                    return
                self.send_response(HTTPStatus.NOT_FOUND)
                self.end_headers()

        server = HTTPServer(("127.0.0.1", 0), Handler)
        port = server.server_address[1]
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            res = mod.run_live_panel_benchmark(
                base_url=f"http://127.0.0.1:{port}",
                label="mock-live",
                poll_interval=0.05,
                timeout_secs=5.0,
            )
            self.assertEqual(res["passed_tasks"], 4)
            self.assertAlmostEqual(res["avg_score"], 94.2)
        finally:
            server.shutdown()
            server.server_close()

    def test_live_panel_polling_retries_transient_timeout(self) -> None:
        mod = _load_runner()
        calls = {"state": 0}
        orig_http = mod._http_json

        def fake_http(url: str, *, method: str = "GET", body=None, timeout: float = 30.0):
            if url.endswith("/api/state"):
                calls["state"] += 1
                if calls["state"] == 1:
                    raise TimeoutError("simulated transient read timeout")
                if calls["state"] == 2:
                    return {"eval_running": False, "eval_history": {"runs": []}}
                return {
                    "eval_running": False,
                    "eval_history": {
                        "runs": [
                            {
                                "ts": "2026-12-19T02:30:00Z",
                                "passed_tasks": 4,
                                "total_tasks": 4,
                                "safety_passed": True,
                                "avg_score": 97.5,
                                "selection": {"verdict": "KEEP", "reason": "recovered"},
                                "tasks": [],
                            }
                        ]
                    },
                }
            return {"ok": True}

        mod._http_json = fake_http
        try:
            res = mod.run_live_panel_benchmark(
                base_url="http://127.0.0.1:8787",
                label="retry-test",
                poll_interval=0.01,
                timeout_secs=2.0,
                http_timeout=0.5,
            )
            self.assertAlmostEqual(res["avg_score"], 97.5)
            self.assertGreaterEqual(calls["state"], 3)
        finally:
            mod._http_json = orig_http

    def test_live_panel_polling_attaches_when_already_running(self) -> None:
        mod = _load_runner()
        calls = {"state": 0, "post": 0}
        orig_http = mod._http_json

        def fake_http(url: str, *, method: str = "GET", body=None, timeout: float = 30.0):
            if method == "POST":
                calls["post"] += 1
                return {"ok": True}
            calls["state"] += 1
            if calls["state"] == 1:
                return {"eval_running": True, "eval_history": {"runs": []}}
            return {
                "eval_running": False,
                "eval_history": {
                    "runs": [
                        {
                            "ts": "2026-12-19T02:35:00Z",
                            "passed_tasks": 4,
                            "total_tasks": 4,
                            "safety_passed": True,
                            "avg_score": 95.0,
                            "selection": {"verdict": "BASELINE", "reason": "attached"},
                            "tasks": [],
                        }
                    ]
                },
            }

        mod._http_json = fake_http
        try:
            res = mod.run_live_panel_benchmark(
                base_url="http://127.0.0.1:8787",
                label="attach-test",
                poll_interval=0.01,
                timeout_secs=2.0,
            )
            self.assertEqual(calls["post"], 0)
            self.assertAlmostEqual(res["avg_score"], 95.0)
        finally:
            mod._http_json = orig_http


if __name__ == "__main__":
    unittest.main()
