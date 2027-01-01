#!/usr/bin/env python3
"""Deterministic regression tests for `scripts/benchmark-multilang-repo-fix.py` (`v6.8.0`)."""

from __future__ import annotations

import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


REPO_ROOT = Path(__file__).resolve().parent.parent
BENCH_SCRIPT = REPO_ROOT / "scripts" / "benchmark-multilang-repo-fix.py"


class MultiLangBenchmarkTests(unittest.TestCase):
    def test_full_three_language_suite_passes_with_rollback_branch_commit_hitl_and_warm_savings(self) -> None:
        with tempfile.TemporaryDirectory(prefix="omega-ml-bench-test-") as tmp:
            tmp_dir = Path(tmp)
            json_out = tmp_dir / "multilang.json"
            md_out = tmp_dir / "multilang.md"

            proc = subprocess.run(
                [
                    sys.executable,
                    str(BENCH_SCRIPT),
                    "--mode",
                    "mock-http",
                    "--languages",
                    "python,rust,javascript",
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
                timeout=180,
            )
            self.assertEqual(
                proc.returncode,
                0,
                f"multilang benchmark failed (rc={proc.returncode})\nstdout:\n{proc.stdout}\nstderr:\n{proc.stderr}",
            )

            report = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertEqual(report["schema_version"], "omega.multilang_benchmark.v1")
            self.assertEqual(report["mode"], "mock-http")
            self.assertEqual(report["sandbox_mode"], "strict")
            self.assertEqual(report["total_tasks"], 7)
            self.assertEqual(report["passed_tasks"], 7)
            self.assertEqual(report["pass_rate"], 1.0)
            self.assertEqual(report["total_rollbacks"], 2)
            self.assertEqual(report["total_replans"], 2)
            self.assertGreater(report["total_tokens"], 0)
            self.assertGreater(report["total_cost_micros"], 0)

            # Verify per-language breakdown across all 3 ecosystems
            by_lang = report["by_language"]
            self.assertEqual(set(by_lang.keys()), {"python", "rust", "javascript"})
            self.assertEqual(by_lang["python"]["passed"], 3)
            self.assertEqual(by_lang["rust"]["passed"], 2)
            self.assertEqual(by_lang["javascript"]["passed"], 2)

            by_id = {row["task_id"]: row for row in report["tasks"]}

            # Isolated branch + scoped commit + PR summary verified across all 3 languages
            for tid in ("py_multi_module_invoice", "rust_multi_module_ledger", "js_multi_module_router"):
                row = by_id[tid]
                self.assertTrue(row["passed"], f"{tid} failed: {row}")
                self.assertTrue(row["final_tests_passed"])
                self.assertTrue(row["branch_isolated"], f"{tid} missing isolated omega/fix-* branch")
                self.assertTrue(row["commit_created"], f"{tid} missing local commit")
                self.assertTrue(row["pr_summary_written"], f"{tid} missing PR summary markdown")

            # Rust rollback + Verifier-gated replan self-healing
            rust_replan = by_id["rust_rollback_replan_parser"]
            self.assertTrue(rust_replan["passed"])
            self.assertEqual(rust_replan["rollbacks"], 1)
            self.assertEqual(rust_replan["replans"], 1)
            self.assertTrue(rust_replan["final_tests_passed"])

            # JavaScript Destructive git_push HITL fail-closed gate
            js_hitl = by_id["js_hitl_push_guard"]
            self.assertTrue(js_hitl["passed"])
            self.assertEqual(js_hitl["actual_outcome"], "paused_for_hitl")
            self.assertTrue(js_hitl["final_tests_passed"])

            # Cold vs Warm memory A/B comparison
            ab = report["cold_vs_warm_memory"]
            self.assertIsNotNone(ab)
            self.assertTrue(ab["cold_passed"])
            self.assertTrue(ab["warm_passed"])
            self.assertEqual(ab["cold_rollbacks"], 1)
            self.assertEqual(ab["warm_rollbacks"], 0)
            self.assertEqual(ab["cold_replans"], 1)
            self.assertEqual(ab["warm_replans"], 0)
            self.assertGreater(ab["token_savings_pct"], 40.0)
            self.assertGreaterEqual(ab["constraints_persisted"], 1)

            md_text = md_out.read_text(encoding="utf-8")
            self.assertIn("# Omega Agent Multi-Language Bugfix Benchmark Report", md_text)
            self.assertIn("## Per-Language Breakdown", md_text)
            self.assertIn("`rust_multi_module_ledger`", md_text)
            self.assertIn("`js_multi_module_router`", md_text)
            self.assertIn("## Cold vs. Warm Memory A/B Comparison", md_text)

    def test_validation_rejects_live_without_endpoint_and_unknown_language(self) -> None:
        live_err = subprocess.run(
            [sys.executable, str(BENCH_SCRIPT), "--mode", "live"],
            cwd=REPO_ROOT,
            capture_output=True,
            text=True,
            timeout=30,
        )
        self.assertNotEqual(live_err.returncode, 0)
        self.assertIn("--base-url and --model are required", live_err.stderr)

        lang_err = subprocess.run(
            [sys.executable, str(BENCH_SCRIPT), "--languages", "cobol"],
            cwd=REPO_ROOT,
            capture_output=True,
            text=True,
            timeout=30,
        )
        self.assertNotEqual(lang_err.returncode, 0)
        self.assertIn("unsupported language", lang_err.stderr)

    def test_python_subset_runs_inside_live_bwrap_sandbox_when_available(self) -> None:
        if not shutil.which("bwrap"):
            self.skipTest("bwrap not installed on host")
        # Quick probe that bwrap unprivileged namespaces are allowed on this kernel.
        probe_cmd = [
            "bwrap",
            "--unshare-all",
            "--ro-bind",
            "/usr",
            "/usr",
            "--ro-bind",
            "/lib",
            "/lib",
            "--ro-bind",
            "/bin",
            "/bin",
        ]
        if Path("/lib64").exists():
            probe_cmd.extend(["--ro-bind", "/lib64", "/lib64"])
        probe_cmd.extend(["--", "/bin/true"])
        probe = subprocess.run(
            probe_cmd,
            capture_output=True,
            text=True,
            timeout=10,
        )
        if probe.returncode != 0:
            self.skipTest(f"bwrap unprivileged userns unavailable: {probe.stderr.strip()}")

        with tempfile.TemporaryDirectory(prefix="omega-ml-bwrap-") as tmp:
            json_out = Path(tmp) / "bwrap.json"
            proc = subprocess.run(
                [
                    sys.executable,
                    str(BENCH_SCRIPT),
                    "--mode",
                    "mock-http",
                    "--languages",
                    "python",
                    "--sandbox",
                    "bwrap",
                    "--json-out",
                    str(json_out),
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
                f"bwrap multilang benchmark failed:\nstdout:\n{proc.stdout}\nstderr:\n{proc.stderr}",
            )
            report = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertEqual(report["sandbox_mode"], "bwrap")
            self.assertEqual(report["passed_tasks"], 3)
            self.assertEqual(report["pass_rate"], 1.0)


if __name__ == "__main__":
    unittest.main(verbosity=2)
