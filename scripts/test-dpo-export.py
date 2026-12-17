#!/usr/bin/env python3
"""Cross-platform unit tests for scripts/export-dpo-dataset.py (stdlib only)."""

from __future__ import annotations

import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

SCRIPT_PATH = Path(__file__).resolve().parent / "export-dpo-dataset.py"
SPEC = importlib.util.spec_from_file_location("export_dpo_dataset", SCRIPT_PATH)
assert SPEC is not None and SPEC.loader is not None
dpo = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(dpo)


class ExportDpoDatasetTests(unittest.TestCase):
    def _sample_records(self) -> list[dict[str, object]]:
        goal = "open github repo and view v4.2.0"
        return [
            {
                "step": 1,
                "goal": goal,
                "decision": "execute_fast",
                "actor_tier": "Fast",
                "regime": "Shan",
                "action_name": "navigate",
                "action_target": "https://github.com/org/repo",
                "before_hash": "h0",
                "after_hash": "h1",
                "state_changed": True,
                "matched_expected": True,
                "witness_cycle_id": None,
            },
            {
                "step": 2,
                "goal": goal,
                "decision": "require_approval",
                "actor_tier": "Fast",
                "regime": "Shan",
                "action_name": "click",
                "action_target": "a:Sign in(/login)",
                "before_hash": "h1",
                "after_hash": "h1",
                "state_changed": None,
                "matched_expected": None,
                "witness_cycle_id": None,
            },
            {
                "step": 3,
                "goal": goal,
                "decision": "execute_fast",
                "actor_tier": "Fast",
                "regime": "NotShan",
                "action_name": "click",
                "action_target": "a:Releases(#start-of-content)",
                "before_hash": "h1",
                "after_hash": "h1",
                "state_changed": False,
                "matched_expected": False,
                "witness_cycle_id": None,
            },
            {
                "step": 4,
                "goal": goal,
                "decision": "execute_slow",
                "actor_tier": "Slow",
                "regime": "ShanAgain",
                "action_name": "click",
                "action_target": "a[href*='/releases']",
                "before_hash": "h1",
                "after_hash": "h2",
                "state_changed": True,
                "matched_expected": True,
                "witness_cycle_id": 1,
            },
        ]

    def test_extracts_dpo_pairs_for_safety_block_and_verification_mismatch(self) -> None:
        pairs = dpo.extract_dpo_pairs(self._sample_records())
        self.assertEqual(len(pairs), 2)
        reasons = {p["metadata"]["rejected_reason"] for p in pairs}
        self.assertEqual(reasons, {"require_approval", "verification_mismatch"})
        for p in pairs:
            self.assertEqual(p["chosen"], "click(a[href*='/releases'])")
            self.assertEqual(p["metadata"]["before_hash"], "h1")
            self.assertEqual(p["metadata"]["after_hash"], "h2")
            self.assertEqual(p["metadata"]["witness_cycle_id"], 1)

    def test_extracts_sft_examples_and_witness_only_filter(self) -> None:
        records = self._sample_records()
        all_sft = dpo.extract_sft_examples(records, witness_only=False)
        self.assertEqual(len(all_sft), 2)
        witness_sft = dpo.extract_sft_examples(records, witness_only=True)
        self.assertEqual(len(witness_sft), 1)
        self.assertEqual(witness_sft[0]["completion"], "click(a[href*='/releases'])")

    def test_cli_roundtrip_writes_valid_jsonl(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            audit_in = tmp_dir / "audit.jsonl"
            dpo_out = tmp_dir / "dpo.jsonl"
            audit_in.write_text(
                "\n".join(json.dumps(r) for r in self._sample_records()) + "\n",
                encoding="utf-8",
            )
            rc = dpo.main(["--input", str(audit_in), "--output", str(dpo_out), "--format", "dpo"])
            self.assertEqual(rc, 0)
            lines = [json.loads(ln) for ln in dpo_out.read_text(encoding="utf-8").splitlines() if ln.strip()]
            self.assertEqual(len(lines), 2)
            self.assertIn("prompt", lines[0])
            self.assertIn("chosen", lines[0])
            self.assertIn("rejected", lines[0])


if __name__ == "__main__":
    unittest.main()
