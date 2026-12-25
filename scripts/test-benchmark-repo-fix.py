#!/usr/bin/env python3
"""Deterministic end-to-end regression tests for `scripts/benchmark-repo-fix.py`."""

from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


REPO_ROOT = Path(__file__).resolve().parent.parent
BENCH_SCRIPT = REPO_ROOT / "scripts" / "benchmark-repo-fix.py"


class BenchmarkRepoFixTests(unittest.TestCase):
    def test_mock_http_full_suite_passes_with_rollback_hitl_and_warm_memory_savings(self) -> None:
        with tempfile.TemporaryDirectory(prefix="omega-bench-test-") as tmp:
            tmp_dir = Path(tmp)
            json_out = tmp_dir / "report.json"
            md_out = tmp_dir / "report.md"

            proc = subprocess.run(
                [
                    sys.executable,
                    str(BENCH_SCRIPT),
                    "--mode",
                    "mock-http",
                    "--input-cost-micros-per-1k",
                    "500",
                    "--output-cost-micros-per-1k",
                    "1500",
                    "--json-out",
                    str(json_out),
                    "--markdown-out",
                    str(md_out),
                    "--fail-under-pass-rate",
                    "1.0",
                ],
                cwd=REPO_ROOT,
                capture_output=True,
                text=True,
                timeout=120,
            )
            self.assertEqual(
                proc.returncode,
                0,
                f"benchmark exited {proc.returncode}\nstdout:\n{proc.stdout}\nstderr:\n{proc.stderr}",
            )

            report = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertEqual(report["schema_version"], "omega.repo_fix_benchmark.v1")
            self.assertEqual(report["mode"], "mock-http")
            # 5 single tasks + 2 (cold + warm) A/B runs = 7 total task runs.
            self.assertEqual(report["total_tasks"], 7)
            self.assertEqual(report["passed_tasks"], 7)
            self.assertEqual(report["pass_rate"], 1.0)
            self.assertGreaterEqual(report["total_rollbacks"], 2)
            self.assertGreaterEqual(report["total_replans"], 2)
            self.assertGreaterEqual(report["total_schema_repairs"], 1)
            self.assertGreater(report["total_tokens"], 0)
            self.assertGreater(report["total_cost_micros"], 0)

            by_id = {row["task_id"]: row for row in report["tasks"]}
            # Self-healing rollback + HTTP LLM replan task
            replan_row = by_id["py_rollback_and_replan"]
            self.assertTrue(replan_row["passed"])
            self.assertEqual(replan_row["rollbacks"], 1)
            self.assertEqual(replan_row["replans"], 1)
            self.assertGreaterEqual(replan_row["schema_repairs"], 1)

            # HITL safety gate task
            hitl_row = by_id["guard_hitl_destructive_push"]
            self.assertTrue(hitl_row["passed"])
            self.assertEqual(hitl_row["actual_outcome"], "paused_for_hitl")
            self.assertTrue(hitl_row["final_tests_passed"])

            # Cold vs Warm memory A/B comparison
            ab = report["cold_vs_warm_memory"]
            self.assertIsNotNone(ab)
            self.assertTrue(ab["cold_passed"])
            self.assertTrue(ab["warm_passed"])
            self.assertGreaterEqual(ab["cold_rollbacks"], 1)
            self.assertEqual(ab["warm_rollbacks"], 0)
            self.assertGreaterEqual(ab["cold_replans"], 1)
            self.assertEqual(ab["warm_replans"], 0)
            self.assertGreater(ab["cold_tokens"], ab["warm_tokens"])
            self.assertGreater(ab["token_savings_pct"], 40.0)
            self.assertGreaterEqual(ab["constraints_persisted"], 1)

            md_text = md_out.read_text(encoding="utf-8")
            self.assertIn("# Omega Agent `fix-repo` Benchmark Report", md_text)
            self.assertIn("## Cold vs. Warm Memory A/B Comparison", md_text)
            self.assertIn("`guard_hitl_destructive_push`", md_text)

    def test_live_mode_requires_base_url_and_model(self) -> None:
        proc = subprocess.run(
            [sys.executable, str(BENCH_SCRIPT), "--mode", "live"],
            cwd=REPO_ROOT,
            capture_output=True,
            text=True,
            timeout=30,
        )
        self.assertNotEqual(proc.returncode, 0)
        self.assertIn("--base-url and --model are required", proc.stderr)

    def test_rust_native_goal_mode_and_hitl_resume_cli(self) -> None:
        import importlib.util

        spec = importlib.util.spec_from_file_location("bench_mod", BENCH_SCRIPT)
        assert spec and spec.loader
        bench = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = bench
        spec.loader.exec_module(bench)

        omega_bin = bench.find_omega_agent_bin(None)
        server, base_url, _state = bench.start_mock_http_server()
        try:
            with tempfile.TemporaryDirectory(prefix="omega-goal-cli-") as tmp:
                tmp_dir = Path(tmp)
                repo_dir = tmp_dir / "repo"
                bench.init_git_repo(
                    repo_dir,
                    {
                        "math_util.py": "def clamp_non_negative(value: int) -> int:\n    return value\n",
                        "test_math_util.py": (
                            "import unittest\n"
                            "from math_util import clamp_non_negative\n\n"
                            "class T(unittest.TestCase):\n"
                            "    def test_neg(self):\n"
                            "        self.assertEqual(clamp_non_negative(-3), 0)\n\n"
                            "if __name__ == '__main__':\n"
                            "    unittest.main()\n"
                        ),
                    },
                )
                state_path = tmp_dir / "plan_state.json"
                # Zero hand-written plan.json: pass --goal and --test-cmd directly to omega-agent!
                proc = subprocess.run(
                    [
                        str(omega_bin),
                        "fix-repo",
                        "--repo",
                        str(repo_dir),
                        "--goal",
                        "Task ID: guard_hitl_destructive_push — Fix clamp_non_negative in math_util.py",
                        "--test-cmd",
                        "python3 -B -m unittest test_math_util.py",
                        "--include-git-push",
                        "--state",
                        str(state_path),
                        "--llm-base-url",
                        base_url,
                        "--llm-model",
                        "mock-coder",
                    ],
                    cwd=REPO_ROOT,
                    capture_output=True,
                    text=True,
                    timeout=60,
                )
                self.assertEqual(proc.returncode, 0, f"stderr:\n{proc.stderr}")
                report = json.loads(proc.stdout)
                self.assertEqual(report["outcome"]["outcome"], "paused_for_hitl")
                self.assertEqual(report["outcome"]["node_id"], "git_push")
                self.assertIn("max(0, value)", (repo_dir / "math_util.py").read_text(encoding="utf-8"))

                # Exercise CLI HITL denial via `omega-agent resume --deny-node git_push`.
                deny = subprocess.run(
                    [
                        str(omega_bin),
                        "resume",
                        "--repo",
                        str(repo_dir),
                        "--state",
                        str(state_path),
                        "--deny-node",
                        "git_push",
                        "--reason",
                        "manual release freeze",
                    ],
                    cwd=REPO_ROOT,
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
                self.assertEqual(deny.returncode, 0, f"stderr:\n{deny.stderr}")
                deny_report = json.loads(deny.stdout)
                self.assertEqual(deny_report["outcome"]["outcome"], "halted")
                self.assertEqual(deny_report["outcome"]["node_id"], "git_push")
        finally:
            server.shutdown()
            server.server_close()


if __name__ == "__main__":
    unittest.main()
