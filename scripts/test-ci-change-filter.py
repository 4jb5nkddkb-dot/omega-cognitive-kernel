#!/usr/bin/env python3
"""Unit tests for scripts/ci-detect-code-changes.py."""

import importlib.util
import unittest
from pathlib import Path

MODULE_PATH = Path(__file__).resolve().parent / "ci-detect-code-changes.py"
SPEC = importlib.util.spec_from_file_location("ci_detect_code_changes", MODULE_PATH)
MOD = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(MOD)


class CiChangeFilterTests(unittest.TestCase):
    def test_docs_and_static_demo_only_skip_heavy_ci(self):
        self.assertFalse(MOD.requires_code_ci(["README.md"]))
        self.assertFalse(MOD.requires_code_ci(["docs/ROADMAP_v6.0.md", "CHANGELOG.md"]))
        self.assertFalse(
            MOD.requires_code_ci(["examples/observability/index.html", "examples/observability/README.md"])
        )
        self.assertFalse(MOD.requires_code_ci([".mailmap", ".github/CODEOWNERS"]))

    def test_code_cargo_workflow_or_script_changes_trigger_ci(self):
        self.assertTrue(MOD.requires_code_ci(["src/lib.rs"]))
        self.assertTrue(MOD.requires_code_ci(["README.md", "src/dual_brain.rs"]))
        self.assertTrue(MOD.requires_code_ci(["Cargo.toml"]))
        self.assertTrue(MOD.requires_code_ci(["deny.toml"]))
        self.assertTrue(MOD.requires_code_ci(["scripts/omega-control-panel.py"]))
        self.assertTrue(MOD.requires_code_ci([".github/workflows/ci.yml"]))
        self.assertTrue(MOD.requires_code_ci(["examples/observability/gateway_metrics_server.py"]))

    def test_empty_file_list_fails_closed(self):
        self.assertTrue(MOD.requires_code_ci([]))
        self.assertTrue(MOD.requires_code_ci(["   "]))


if __name__ == "__main__":
    unittest.main()
