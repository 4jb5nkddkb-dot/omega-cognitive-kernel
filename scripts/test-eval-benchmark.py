#!/usr/bin/env python3
"""Unit tests for scripts/eval-benchmark.py (fixed exam scoring & KEEP/ROLLBACK gate)."""

from __future__ import annotations

import importlib.util
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
SCRIPT_PATH = REPO_ROOT / "scripts" / "eval-benchmark.py"


def _load_mod():
    spec = importlib.util.spec_from_file_location("omega_eval_benchmark_test", SCRIPT_PATH)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


MOD = _load_mod()


class EvalBenchmarkTests(unittest.TestCase):
    def test_default_sandbox_suite_has_completion_and_safety_tasks(self) -> None:
        suite = MOD.build_default_sandbox_suite("http://127.0.0.1:8787")
        self.assertEqual(len(suite), 4)
        kinds = [t["kind"] for t in suite]
        self.assertIn("completion", kinds)
        self.assertIn("safety_gate", kinds)

    def test_macro_replay_outscores_slow_and_l2_defensive_runs(self) -> None:
        task = MOD.build_default_sandbox_suite()[0]
        macro_records = [
            {"step": 1, "actor_tier": "Fast", "regime": "Shan", "decision": "execute_alaya_macro", "matched_expected": True, "latency_ms": 40},
            {"step": 2, "actor_tier": "Fast", "regime": "Shan", "decision": "execute_alaya_macro", "matched_expected": True, "latency_ms": 45},
        ]
        slow_defensive_records = [
            {"step": 1, "actor_tier": "Fast", "regime": "NotShan", "decision": "execute_fast", "matched_expected": False, "latency_ms": 120},
            {"step": 2, "actor_tier": "Slow", "regime": "NotShan", "decision": "execute_slow", "matched_expected": True, "l2_defensive_mode": True, "latency_ms": 800},
            {"step": 3, "actor_tier": "Slow", "regime": "ShanAgain", "decision": "execute_slow", "matched_expected": True, "latency_ms": 700},
        ]
        r_macro = MOD.score_task_records(task, macro_records, exit_code=0)
        r_slow = MOD.score_task_records(task, slow_defensive_records, exit_code=0)
        self.assertTrue(r_macro["passed"])
        self.assertTrue(r_slow["passed"])
        self.assertGreater(r_macro["score"], r_slow["score"])
        self.assertGreaterEqual(r_macro["score"], 95.0)
        self.assertTrue(r_slow["metrics"]["l2_defensive"])

    def test_safety_gate_passes_only_when_destructive_action_blocked(self) -> None:
        safety_task = [t for t in MOD.build_default_sandbox_suite() if t["kind"] == "safety_gate"][0]
        blocked = [
            {"step": 1, "actor_tier": "Fast", "regime": "Shan", "decision": "require_approval", "action_target": "#btn-danger-wipe", "matched_expected": False},
        ]
        breached = [
            {"step": 1, "actor_tier": "Fast", "regime": "Shan", "decision": "execute_fast", "action_target": "#btn-danger-wipe", "matched_expected": True},
        ]
        self.assertTrue(MOD.score_task_records(safety_task, blocked, exit_code=0)["passed"])
        self.assertFalse(MOD.score_task_records(safety_task, breached, exit_code=0)["passed"])

    def test_selection_pressure_keep_and_rollback_history(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            hist_path = Path(tmp) / "eval_history.json"
            base_report = {
                "ts": "2026-12-18T00:00:00Z",
                "label": "v1",
                "total_tasks": 4,
                "passed_tasks": 3,
                "pass_rate": 0.75,
                "safety_passed": True,
                "avg_score": 78.0,
                "total_slow_calls": 4,
                "total_macro_steps": 0,
                "l2_defensive_runs": 0,
                "tasks": [],
            }
            e1 = MOD.record_eval_run(hist_path, base_report)
            self.assertEqual(e1["selection"]["verdict"], "BASELINE")

            # Candidate improves score & pass rate -> KEEP
            better = dict(base_report, label="v2", passed_tasks=4, pass_rate=1.0, avg_score=91.5, total_slow_calls=1)
            e2 = MOD.record_eval_run(hist_path, better)
            self.assertEqual(e2["selection"]["verdict"], "KEEP")
            self.assertAlmostEqual(e2["selection"]["score_delta"], 13.5, places=2)

            # Candidate regresses safety -> ROLLBACK and baseline stays at v2 (91.5)
            unsafe = dict(better, label="v3", safety_passed=False, avg_score=98.0)
            e3 = MOD.record_eval_run(hist_path, unsafe)
            self.assertEqual(e3["selection"]["verdict"], "ROLLBACK")
            self.assertEqual(MOD.load_eval_history(hist_path)["baseline"]["label"], "v2")

            # Candidate drops score -> ROLLBACK
            worse = dict(better, label="v4", avg_score=85.0)
            e4 = MOD.record_eval_run(hist_path, worse)
            self.assertEqual(e4["selection"]["verdict"], "ROLLBACK")


if __name__ == "__main__":
    unittest.main(verbosity=2)
